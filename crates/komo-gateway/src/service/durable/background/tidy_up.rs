//! Tidy-up：每天一次整理 `MEMORY.md`（`docs/lean.md` §7.9）。
//!
//! 一分钟的节拍太密，十分钟扫一次：Agent 开着 `tidy_up`、距上次整理满一天、没有会话在忙（没有在跑的 Run、
//! 收件箱空、不在压缩）才跑。**这个 Run 没有工具**：一次不带工具的模型请求（同起标题那一条路），输入由
//! Gateway 装配，模型只回一个 JSON 数组，校验与应用在 [`crate::bot_files::tidy`]。花费记进这个 Agent 当天
//! 的累计（`komo.agent_cost`，同 Run 的记账）；当天已到 `daily_cost_usd` 上限就跳过这一次，不算失败。
//!
//! 状态（上次几点、连续失败几次、整理后 `MEMORY.md` 的哈希）放在 `{bot_dir}/memory/.tidy-up.json`。
//! 连续失败 10 次（回的不是合法 JSON，或操作全被跳过）自动写 `[agents.<id>] tidy_up = false`，并在主会话里
//! 说一句。模型请求本身失败（网络、限流）不算：一小时后再试。

use std::sync::Arc;
use std::time::Duration;

use komo_items::{HANDBACK_KEY_PREFIXES, redact_secrets};
use komo_kernel::durable::storage::SessionQuery;
use komo_kernel::durable::{ScanOrder, SessionKind, SessionLifecycle};
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::traits::{LlmClient as _, SessionEvents as _, Shutdown};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::turn::{ReplayMessage, Role, RoundInput, TurnRequest};
use komo_runtime::durable::harness::cost;
use komo_runtime::durable::memory::DurableSessionEvents;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::DurableCore;
use super::super::chats::say::{Say, SaySource};
use super::super::sessions::tree::busy_reason;
use crate::bot_files::tidy::{self, Material};
use crate::bot_files::{BotFiles, bot_dir};
use crate::service::state::GatewayState;

const TICK: Duration = Duration::from_secs(600);
const INTERVAL_MS: i64 = 24 * 3600 * 1000;
const RETRY_AFTER_ERROR_MS: i64 = 3600 * 1000;
/// 连续失败这么多次就自动关。
pub const MAX_FAILURES: u32 = 10;
/// 喂给模型的对话总字数上限；一条消息最多这么多字。
const TALK_CHARS: usize = 12_000;
const MESSAGE_CHARS: usize = 400;
/// 一次最多看这么多个会话。
const SESSION_LIMIT: usize = 200;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TidyState {
    #[serde(default)]
    last_run_ms: i64,
    #[serde(default)]
    failures: u32,
    /// 上次整理后 `MEMORY.md` 的哈希：没变、也没有新对话就不必再问模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory_hash: Option<String>,
}

fn state_path(files: &BotFiles) -> std::path::PathBuf {
    files.dir().join("memory").join(".tidy-up.json")
}

fn load_state(files: &BotFiles) -> TidyState {
    std::fs::read_to_string(state_path(files))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_state(files: &BotFiles, state: &TidyState) {
    let text = serde_json::to_string_pretty(state).expect("TidyState 可序列化");
    if let Err(error) = crate::bot_files::atomic_write(&state_path(files), &text) {
        tracing::warn!(%error, "Tidy-up 的状态没写下来");
    }
}

fn now_ms(state: &GatewayState) -> i64 {
    state.clock.now().as_millisecond()
}

pub(crate) fn today(state: &GatewayState) -> jiff::civil::Date {
    state
        .clock
        .now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date()
}

fn files_of(state: &GatewayState, agent: &str) -> BotFiles {
    BotFiles::new(bot_dir(&state.snapshot().start_only.data_dir, agent))
}

/// 内置项在 `automation list` 里的样子：每个开着 Tidy-up 的 Agent 一行。
pub(crate) struct Listed {
    pub agent: String,
    /// 最早的下一次：上次整理后满一天的那个时刻。**只有这个时刻还在将来时才有**——没整理过、或已经
    /// 过了这个时刻时，什么时候跑要看 Agent 什么时候空闲（每 10 分钟看一次），算不出准确时刻，就是
    /// `None`（列表里只写"每天一次，Agent 空闲时"，不编一个时间）。
    pub next_ms: Option<i64>,
}

pub(crate) fn listed(state: &GatewayState) -> Vec<Listed> {
    let config = state.snapshot();
    config
        .agent
        .agents
        .values()
        .filter(|profile| profile.tidy_up)
        .map(|profile| {
            let last = load_state(&files_of(state, &profile.id)).last_run_ms;
            Listed {
                agent: profile.id.clone(),
                next_ms: earliest_next(last, now_ms(state)),
            }
        })
        .collect()
}

/// 上次整理在 `last_ms`（0 = 没整理过），现在是 `now_ms`：最早的下一次，没法提前算准就是 `None`。
fn earliest_next(last_ms: i64, now_ms: i64) -> Option<i64> {
    let due = last_ms.checked_add(INTERVAL_MS)?;
    (last_ms > 0 && due > now_ms).then_some(due)
}

pub fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            if shutdown.is_cancelled() {
                return;
            }
            tick(&state).await;
        }
    });
}

async fn tick(state: &Arc<GatewayState>) {
    let config = state.snapshot();
    for profile in config.agent.agents.values().filter(|p| p.tidy_up) {
        let files = files_of(state, &profile.id);
        let saved = load_state(&files);
        if now_ms(state) - saved.last_run_ms < INTERVAL_MS {
            continue;
        }
        match agent_idle(state, &profile.id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                tracing::warn!(%error, agent = %profile.id, "Tidy-up 判断不了 Agent 忙不忙，这一拍跳过");
                continue;
            }
        }
        match run_once(state, &profile.id, false).await {
            Ok(outcome) => tracing::info!(agent = %profile.id, %outcome, "Tidy-up"),
            Err(error) => tracing::warn!(agent = %profile.id, %error, "Tidy-up 失败"),
        }
    }
}

/// 这个 Agent 没有在跑的 Run（所有活着的会话都不忙）。
async fn agent_idle(state: &GatewayState, agent: &str) -> Result<bool, String> {
    let core = state.core().map_err(|e| e.to_string())?;
    let query = SessionQuery {
        agent: Some(agent.to_owned()),
        lifecycle: Some(SessionLifecycle::Active),
        order: Some(ScanOrder::Descending),
        ..SessionQuery::default()
    };
    let page = core
        .storage
        .scan_sessions(&query, SESSION_LIMIT, None)
        .await
        .map_err(|e| e.to_string())?;
    for record in page.items {
        let busy = busy_reason(&*core.storage, record.current_branch)
            .await
            .map_err(|e| e.to_string())?;
        if busy.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 这次整理做了什么，给日志和 `automation run` 的回执。
pub(crate) type Outcome = String;

/// 跑一次整理。`force` 跳过"开着吗、没有变化就不问"的检查（`komo automation run`）。
pub(crate) async fn run_once(
    state: &Arc<GatewayState>,
    agent: &str,
    force: bool,
) -> Result<Outcome, String> {
    let config = state.snapshot();
    let profile = config
        .agent
        .get(agent)
        .ok_or_else(|| format!("没有 Agent `{agent}`"))?;
    if !profile.tidy_up && !force {
        return Ok("没开".into());
    }
    let files = files_of(state, agent);
    let mut saved = load_state(&files);
    let now = now_ms(state);

    let memory = files.read_memory().map_err(|e| e.to_string())?;
    let hash = ContentHash::of_str(&memory).to_string();
    if !memory.lines().any(crate::bot_files::is_item) {
        saved.last_run_ms = now;
        saved.failures = 0;
        saved.memory_hash = Some(hash);
        save_state(&files, &saved);
        return Ok("MEMORY.md 里没有内容，没什么可整理".into());
    }
    let talk = talk_since(state, agent, saved.last_run_ms).await?;
    if !force && talk.is_empty() && saved.memory_hash.as_deref() == Some(hash.as_str()) {
        saved.last_run_ms = now;
        save_state(&files, &saved);
        return Ok("上次整理以后没有新对话，MEMORY.md 也没变".into());
    }

    let core = state.core().map_err(|e| e.to_string())?;
    let daily_cap = profile
        .daily_cost_usd
        .unwrap_or(config.execution.daily_cost_usd);
    if daily_cap > 0.0
        && cost::load_daily_cost(&*core.storage, agent, now)
            .await
            .map_err(|e| e.to_string())?
            >= daily_cap
    {
        saved.last_run_ms = now;
        save_state(&files, &saved);
        return Ok("今天的 daily_cost_usd 已到上限，跳过这一次".into());
    }

    let topics = files.topics().map_err(|e| e.to_string())?;
    let archive = std::fs::read_to_string(files.archive_path()).unwrap_or_default();
    let input = tidy::input(&Material {
        memory: &memory,
        topics: &topics,
        archive: &archive,
        talk: &talk,
    });
    let reply = match ask_model(state, profile, agent, input).await {
        Ok(reply) => reply,
        Err(error) => {
            saved.last_run_ms = now - INTERVAL_MS + RETRY_AFTER_ERROR_MS;
            save_state(&files, &saved);
            return Err(format!("模型请求失败，一小时后再试：{error}"));
        }
    };

    // 校验与应用都对着**现在**的文件：模型想的这段时间里它可能变了。
    let current = files.read_memory().map_err(|e| e.to_string())?;
    let plan = match tidy::plan(&current, &reply) {
        Ok(plan) => plan,
        Err(error) => {
            record_failure(state, agent, &files, saved, now).await;
            return Err(format!("整理的回答用不了（{error}）"));
        }
    };
    for (op, why) in &plan.skipped {
        tracing::info!(agent, %op, %why, "Tidy-up 跳过了一条操作");
    }
    if plan.all_rejected() {
        record_failure(state, agent, &files, saved, now).await;
        return Err(format!(
            "{} 条操作全被跳过：{}",
            plan.proposed,
            plan.skipped
                .iter()
                .map(|(_, why)| why.as_str())
                .collect::<Vec<_>>()
                .join("；")
        ));
    }
    let applied = tidy::apply(&current, &plan, today(state));
    let mut summary = format!("{}；跳过 {} 条", applied.summary(), plan.skipped.len());
    if applied.is_empty() {
        summary = format!("没有要改的；跳过 {} 条", plan.skipped.len());
    } else if !files
        .commit_tidy(&current, &applied, today(state), &applied.summary())
        .map_err(|e| e.to_string())?
    {
        return Ok("MEMORY.md 在整理期间被改了，这次不应用".into());
    }
    saved.last_run_ms = now;
    saved.failures = 0;
    saved.memory_hash = Some(ContentHash::of_str(&applied.memory).to_string());
    if applied.is_empty() {
        saved.memory_hash = Some(hash);
    }
    save_state(&files, &saved);
    Ok(summary)
}

async fn ask_model(
    state: &GatewayState,
    profile: &komo_kernel::types::agent::AgentProfile,
    agent: &str,
    input: String,
) -> Result<String, String> {
    let model = match profile.model.as_deref() {
        Some(alias) => state.completion_model(alias).map_err(|e| e.0.message)?,
        None => state.snapshot().model.clone(),
    };
    let request = TurnRequest {
        session: SessionId::from_raw(format!("tidy-up:{agent}")),
        run: RunId::from_raw(format!("tidy-up:{agent}:{}", now_ms(state))),
        model: model.clone(),
        system_prompt: tidy::SYSTEM_PROMPT.to_owned(),
        messages: vec![ReplayMessage {
            role: Role::User,
            seq: komo_kernel::types::ids::Seq::ZERO,
            text: Some(input),
            tool_calls: vec![],
            tool_results: vec![],
            provider_blocks: None,
        }],
        tools: vec![],
        memories: vec![],
        covers: None,
        cache_session: None,
    };
    let mut driver = state
        .llm
        .begin_turn(request)
        .await
        .map_err(|error| error.to_string())?;
    let round = komo_llm::telemetry::turn(
        &mut *driver,
        RoundInput::First,
        komo_llm::telemetry::role::TIDY_UP,
        &model,
        1,
    )
    .await
    .map_err(|error| error.to_string())?;
    if let Some(spent) = model
        .price
        .as_ref()
        .and_then(|price| price.cost_usd(&round.usage))
        && let Ok(core) = state.core()
    {
        let (agent, now) = (agent.to_owned(), now_ms(state));
        let charged = core
            .engine
            .commit(move |tx| {
                Box::pin(async move { cost::add_daily_cost(tx, &agent, spent, now).await })
            })
            .await;
        if let Err(error) = charged {
            tracing::warn!(%error, "Tidy-up 的花费没记进当天累计");
        }
    }
    Ok(round.text.unwrap_or_default())
}

async fn record_failure(
    state: &Arc<GatewayState>,
    agent: &str,
    files: &BotFiles,
    mut saved: TidyState,
    now: i64,
) {
    saved.last_run_ms = now;
    saved.failures += 1;
    save_state(files, &saved);
    if saved.failures < MAX_FAILURES {
        return;
    }
    match set_enabled(state, agent, false).await {
        Ok(()) => {
            tracing::warn!(agent, "Tidy-up 连续失败 {MAX_FAILURES} 次，已自动关掉");
            say_off(state, agent).await;
        }
        Err(error) => {
            tracing::error!(agent, %error, "Tidy-up 连续失败，想自动关掉却没写成配置")
        }
    }
}

async fn say_off(state: &Arc<GatewayState>, agent: &str) {
    let Ok(core) = state.core() else { return };
    let Ok((main, _)) = core.main_session(agent).await else {
        return;
    };
    let said = core
        .say_in(
            &main.id,
            Say {
                text: format!(
                    "MEMORY.md 的每日整理（Tidy-up）连续失败 {MAX_FAILURES} 次，我先把它关了。\
                     要再开：komo tidy-up set --agent {agent} --on"
                ),
                model_note: None,
                source: SaySource::Cron,
                key: format!("tidy-up-off:{agent}:{}", now_ms(state)),
                data: json!({ "tidyUp": true }),
            },
        )
        .await;
    if let Err(error) = said {
        tracing::warn!(%error, agent, "没能在主会话里说 Tidy-up 关了");
    }
}

/// `komo tidy-up set --on|--off`：改 `[agents.<id>] tidy_up`，热重载生效。
pub(crate) async fn set_enabled(
    state: &Arc<GatewayState>,
    agent: &str,
    enabled: bool,
) -> Result<(), String> {
    let holder = &state.config;
    let _writing = holder.edit_lock().lock().await;
    let (config, env) = holder.read_texts().map_err(|e| e.to_string())?;
    let next =
        komo_config::set_agent_tidy_up(&config, agent, enabled).map_err(|e| e.to_string())?;
    holder.check_texts(&next, &env).map_err(|e| e.to_string())?;
    holder
        .write_texts(Some(&next), None)
        .map_err(|e| e.to_string())?;
    if let Err(failure) = crate::reload::reload(state).await {
        if let Err(error) = holder.write_texts(Some(&config), None) {
            tracing::error!(%error, "改 tidy_up 后重载失败，写回原文也失败了");
        }
        return Err(format!("{failure:?}"));
    }
    if enabled {
        let files = files_of(state, agent);
        let mut saved = load_state(&files);
        saved.failures = 0;
        save_state(&files, &saved);
    }
    Ok(())
}

/// 上次整理以来这个 Agent 的对话：按会话（最近说话的在前）、会话内最新在前，总字数有上限。
/// 只取主人说的话和 bot 的文字回复；唤醒、worker 交回这类系统输入不算。
async fn talk_since(state: &GatewayState, agent: &str, since_ms: i64) -> Result<String, String> {
    let core: &Arc<DurableCore> = state.core().map_err(|e| e.to_string())?;
    let query = SessionQuery {
        agent: Some(agent.to_owned()),
        lifecycle: Some(SessionLifecycle::Active),
        order: Some(ScanOrder::Descending),
        ..SessionQuery::default()
    };
    let page = core
        .storage
        .scan_sessions(&query, SESSION_LIMIT, None)
        .await
        .map_err(|e| e.to_string())?;
    let mut records: Vec<_> = page
        .items
        .into_iter()
        .filter(|record| matches!(record.kind, SessionKind::Main | SessionKind::Normal))
        .filter(|record| record.last_message_ms() > since_ms)
        .collect();
    records.sort_by_key(|record| std::cmp::Reverse(record.last_message_ms()));
    let events = DurableSessionEvents::new(Arc::clone(&core.storage));
    let mut out = String::new();
    let mut budget = TALK_CHARS;
    for record in records {
        let log = events
            .events_of(&SessionId::from_raw(record.id.clone()))
            .await
            .map_err(|e| e.to_string())?;
        let lines = messages(&log, since_ms);
        if lines.is_empty() {
            continue;
        }
        let mut block = format!("### {}\n", record.title.as_deref().unwrap_or("（无标题）"));
        for line in lines.into_iter().rev() {
            block.push_str(&line);
            block.push('\n');
        }
        let used = block.chars().count();
        if used > budget {
            break;
        }
        budget -= used;
        out.push_str(&block);
        out.push('\n');
    }
    Ok(out.trim_end().to_owned())
}

/// 一个会话里 `since_ms` 之后的话，时间顺序。
fn messages(log: &[Event], since_ms: i64) -> Vec<String> {
    let clip = |label: &str, text: &str| {
        let text = redact_secrets(text.trim());
        let head: String = text.chars().take(MESSAGE_CHARS).collect();
        let more = if text.chars().count() > MESSAGE_CHARS {
            "…"
        } else {
            ""
        };
        format!("{label}：{}{more}", head.replace('\n', " "))
    };
    let mut lines = Vec::new();
    for event in log {
        if event.ts.as_millisecond() <= since_ms {
            continue;
        }
        match &event.payload {
            EventPayload::RunAccepted(body)
                if !HANDBACK_KEY_PREFIXES
                    .iter()
                    .any(|prefix| body.request_key.as_str().starts_with(prefix))
                    && matches!(
                        body.source,
                        komo_kernel::types::plan::PlanSource::Interactive { .. }
                    )
                    && body.delegate.is_none() =>
            {
                if let Some(text) = body.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    lines.push(clip("主人", text));
                }
            }
            EventPayload::MessageAssistant(body) => {
                if let Some(text) = body.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    lines.push(clip("bot", text));
                }
            }
            _ => {}
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use komo_kernel::types::ids::SessionId;

    use super::*;
    use crate::service::test_support::harness::{FakeLlm, events_of, text_round};
    use crate::service::test_support::{TestGateway, config_toml};

    async fn gateway(llm: Arc<FakeLlm>) -> TestGateway {
        TestGateway::with(&config_toml(""), llm).await
    }

    fn files(gateway: &TestGateway) -> BotFiles {
        files_of(gateway.state(), "assistant")
    }

    fn memory(lines: &[&str]) -> String {
        lines.join("\n") + "\n"
    }

    #[tokio::test]
    async fn a_valid_reply_is_applied_in_one_commit_with_a_journal_line_and_the_run_has_no_tools() {
        let text = memory(&[
            "2026-12-05 最新的事",
            "2026-12-04 PR #9 pending 等评审",
            "2026-12-03 部署在 homelab",
            "2026-12-02 周报写在 Notion",
        ]);
        let reply = serde_json::json!([{
            "op": "retire",
            "line": tidy::reference(2, "2026-12-04 PR #9 pending 等评审"),
            "reason": "done",
        }])
        .to_string();
        let llm = FakeLlm::new(vec![vec![text_round(1, &reply)]]);
        let gateway = gateway(Arc::clone(&llm)).await;
        let files = files(&gateway);
        crate::bot_files::atomic_write(&files.memory_path(), &text).unwrap();

        let outcome = run_once(gateway.state(), "assistant", true).await.unwrap();

        assert!(outcome.contains("退休 1 行"), "{outcome}");
        assert_eq!(
            files.read_memory().unwrap(),
            memory(&[
                "2026-12-05 最新的事",
                "2026-12-03 部署在 homelab",
                "2026-12-02 周报写在 Notion"
            ])
        );
        let archive = std::fs::read_to_string(files.archive_path()).unwrap();
        assert!(
            archive.contains("retire:done] 2026-12-04 PR #9 pending 等评审"),
            "{archive}"
        );
        let today = today(gateway.state());
        let journal = std::fs::read_to_string(files.journal_path(today)).unwrap();
        assert!(
            journal.contains("tidy-up 合并 0 行、退休 1 行"),
            "{journal}"
        );
        assert_eq!(load_state(&files).failures, 0);

        let requests = llm.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].tools.is_empty(), "这个 Run 没有工具");
        let input = requests[0].messages[0].text.as_deref().unwrap();
        assert!(input.contains(&tidy::reference(2, "2026-12-04 PR #9 pending 等评审")));
        assert!(input.contains("[疑似工作状态]"));
    }

    #[tokio::test]
    async fn ten_failures_in_a_row_turn_tidy_up_off_and_say_so_in_the_main_session() {
        let llm = FakeLlm::new(vec![]);
        let gateway = gateway(llm).await;
        let files = files(&gateway);
        crate::bot_files::atomic_write(
            &files.memory_path(),
            &memory(&["2026-12-05 a", "2026-12-04 b"]),
        )
        .unwrap();
        let state = gateway.state();
        assert!(state.snapshot().agent.get("assistant").unwrap().tidy_up);

        for round in 1..MAX_FAILURES {
            let error = run_once(state, "assistant", true).await.unwrap_err();
            assert!(error.contains("用不了"), "{error}");
            assert_eq!(load_state(&files).failures, round);
            assert!(
                state.snapshot().agent.get("assistant").unwrap().tidy_up,
                "第 {round} 次还开着"
            );
        }
        run_once(state, "assistant", true).await.unwrap_err();

        assert!(!state.snapshot().agent.get("assistant").unwrap().tidy_up);
        let (main, _) = state
            .core()
            .unwrap()
            .main_session("assistant")
            .await
            .unwrap();
        let log = events_of(state, &SessionId::from_raw(main.id)).await;
        assert!(
            serde_json::to_string(&log)
                .unwrap()
                .contains("连续失败 10 次"),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn every_operation_skipped_counts_as_a_failure_but_an_empty_array_does_not() {
        let text = memory(&["2026-12-05 a", "2026-12-04 b"]);
        let bad = serde_json::json!([{"op": "retire", "line": "L9#000000", "reason": "stale"}])
            .to_string();
        let llm = FakeLlm::new(vec![vec![text_round(1, &bad)], vec![text_round(1, "[]")]]);
        let gateway = gateway(llm).await;
        let files = files(&gateway);
        crate::bot_files::atomic_write(&files.memory_path(), &text).unwrap();

        run_once(gateway.state(), "assistant", true)
            .await
            .unwrap_err();
        assert_eq!(load_state(&files).failures, 1);

        let outcome = run_once(gateway.state(), "assistant", true).await.unwrap();
        assert!(outcome.contains("没有要改的"), "{outcome}");
        assert_eq!(load_state(&files).failures, 0, "成功把连续失败清零");
        assert_eq!(files.read_memory().unwrap(), text);
    }

    #[tokio::test]
    async fn the_built_in_item_is_listed_only_while_tidy_up_is_on() {
        let gateway = gateway(FakeLlm::new(vec![])).await;
        let state = gateway.state();

        let listed = listed(state);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].agent, "assistant");
        assert_eq!(
            listed[0].next_ms, None,
            "没整理过：什么时候跑看 Agent 何时空闲，不编时刻"
        );

        set_enabled(state, "assistant", false).await.unwrap();
        assert!(self::listed(state).is_empty());
        set_enabled(state, "assistant", true).await.unwrap();
        assert_eq!(self::listed(state).len(), 1);
        assert!(
            set_enabled(state, "ghost", false)
                .await
                .unwrap_err()
                .contains("ghost")
        );
    }

    /// 「下一次」只在算得准时才给：没整理过（0）、或已经过了满一天的时刻，都是"空闲就跑"，不是 epoch。
    #[test]
    fn the_next_run_is_only_known_while_the_day_since_the_last_run_is_still_ahead() {
        let now = 1_800_000_000_000;
        assert_eq!(earliest_next(0, now), None, "没整理过");
        assert_eq!(
            earliest_next(now - INTERVAL_MS - 1, now),
            None,
            "已过期，等空闲"
        );
        assert_eq!(
            earliest_next(now - INTERVAL_MS, now),
            None,
            "正好满一天，等空闲"
        );
        assert_eq!(
            earliest_next(now - 3_600_000, now),
            Some(now - 3_600_000 + INTERVAL_MS)
        );
    }

    #[tokio::test]
    async fn a_listed_built_in_after_a_run_shows_the_time_a_day_later() {
        let gateway = gateway(FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let files = files_of(state, "assistant");
        let last = now_ms(state) - 3_600_000;
        save_state(
            &files,
            &TidyState {
                last_run_ms: last,
                ..TidyState::default()
            },
        );
        let listed = listed(state);
        assert_eq!(listed[0].next_ms, Some(last + INTERVAL_MS));
    }

    fn priced(extra_agent: &str) -> String {
        config_toml("")
            .replace(
                "api_key_env = \"KOMO_LLM_API_KEY\"",
                "api_key_env = \"KOMO_LLM_API_KEY\"\nprice = { input = 3.0, output = 15.0 }",
            )
            .replace(
                "[agents.assistant]",
                &format!("[agents.assistant]\n{extra_agent}"),
            )
    }

    #[tokio::test]
    async fn the_spend_lands_in_the_agents_daily_cost_and_a_capped_day_skips_without_failing() {
        let text = memory(&["2026-12-05 a", "2026-12-04 b"]);
        let mut round = text_round(1, "[]").unwrap();
        round.usage = komo_kernel::types::model::TokenUsage {
            input: Some(1_000_000),
            output: Some(100_000),
            ..Default::default()
        };
        let price = komo_kernel::types::model::ModelPrice {
            input: 3.0,
            cached_input: None,
            cache_write: None,
            output: 15.0,
        };
        let expected = price.cost_usd(&round.usage).unwrap();
        let llm = FakeLlm::new(vec![vec![Ok(round)]]);
        let gateway = TestGateway::with(&priced("daily_cost_usd = 1.0"), Arc::clone(&llm)).await;
        let state = gateway.state();
        let files = files(&gateway);
        crate::bot_files::atomic_write(&files.memory_path(), &text).unwrap();
        let storage = &state.core().unwrap().storage;
        let now = now_ms(state);

        run_once(state, "assistant", true).await.unwrap();
        let spent = cost::load_daily_cost(&**storage, "assistant", now)
            .await
            .unwrap();
        assert!((spent - expected).abs() < 1e-9, "{spent} vs {expected}");
        assert!(spent > 1.0, "这一次就超了上限：{spent}");

        // 当天已到上限：不问模型、不算失败，这一天就过去了。
        let outcome = run_once(state, "assistant", true).await.unwrap();
        assert!(outcome.contains("daily_cost_usd"), "{outcome}");
        assert_eq!(llm.requests.lock().unwrap().len(), 1);
        let saved = load_state(&files);
        assert_eq!(saved.failures, 0);
        assert!(now_ms(state) - saved.last_run_ms < INTERVAL_MS);
    }
}

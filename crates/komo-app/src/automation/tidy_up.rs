//! Tidy-up：每天一次整理 `MEMORY.md`（`docs/lean.md` §7.9）。内置自动化，同主动看看一样归 `automation`。
//!
//! 一分钟的节拍太密，十分钟扫一次：Agent 开着 `tidy_up`、距上次整理满一天、没有会话在忙（没有在跑的 Run、
//! 收件箱空、不在压缩）才跑。**这个 Run 没有工具**：一次不带工具的模型请求（同起标题那一条路），输入由
//! 每天的 Tidy-up 会话不限成本上限。
//!
//! 状态（上次几点、连续失败几次、整理后 `MEMORY.md` 的哈希）放在 `{bot_dir}/memory/.tidy-up.json`。
//! 连续失败 10 次（回的不是合法 JSON，或操作全被跳过）自动写 `[agents.<id>] tidy_up = false`，并在主会话里
//! 说一句。模型请求本身失败（网络、限流）不算：一小时后再试。

use std::sync::Arc;
use std::time::Duration;

use crate::evidence::HANDBACK_KEY_PREFIXES;
use crate::secrets::redact_secrets;
use komo_kernel::durable::storage::SessionQuery;
use komo_kernel::durable::{ScanOrder, SessionKind, SessionLifecycle};
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::traits::{LlmClient as _, SessionEvents as _, Shutdown};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::reply::{ReceiptDocument, ReplyFrom, ReplyKind, ReplyReceipt};
use komo_kernel::types::turn::{ReplayMessage, Role, RoundInput, TurnRequest};
use komo_runtime::durable::harness::InputEntry;
use komo_runtime::durable::memory::DurableSessionEvents;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Automations;
use crate::bot_files::BotFiles;
use crate::bot_files::tidy::{self, Material};
use crate::chat::chats::say::{Say, SaySource};
use crate::chat::sessions::tree::busy_reason;
use crate::chat::submit::InputRequest;
use crate::durable::DurableCore;

const TICK: Duration = Duration::from_secs(600);
pub const INTERVAL_MS: i64 = 24 * 3600 * 1000;
const RETRY_AFTER_ERROR_MS: i64 = 3600 * 1000;
/// 连续失败这么多次就自动关。
pub const MAX_FAILURES: u32 = 10;
/// 喂给模型的对话总字数上限；单个会话、单条消息的字数上限。
const TALK_CHARS: usize = 12_000;
const CHAT_CHARS: usize = 4_000;
const MESSAGE_CHARS: usize = 400;
/// 一次最多看这么多个会话。
const SESSION_LIMIT: usize = 200;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TidyState {
    #[serde(default)]
    pub last_run_ms: i64,
    #[serde(default)]
    pub failures: u32,
    /// 上次整理后 `MEMORY.md` 的哈希：没变、也没有新对话就不必再问模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_hash: Option<String>,
    /// 已经唤醒 bot 去挪过的键（「提升到共享」「挪进 SOUL」）：同一句只交代一次。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<String>,
}

fn state_path(files: &BotFiles) -> std::path::PathBuf {
    files.dir().join("memory").join(".tidy-up.json")
}

pub fn load_state(files: &BotFiles) -> TidyState {
    std::fs::read_to_string(state_path(files))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_state(files: &BotFiles, state: &TidyState) {
    let text = serde_json::to_string_pretty(state).expect("TidyState 可序列化");
    if let Err(error) = crate::bot_files::atomic_write(&state_path(files), &text) {
        tracing::warn!(%error, "Tidy-up 的状态没写下来");
    }
}

pub fn now_ms(automations: &Automations) -> i64 {
    automations.base.clock.now().as_millisecond()
}

/// 用户时区里的今天（`[owner] timezone`，没写是系统时区）：整理的日切与 journal 日期。
pub fn today(automations: &Automations) -> jiff::civil::Date {
    crate::owner_time::owner_today(&automations.base.snapshot(), automations.base.clock.now())
}

pub fn files_of(automations: &Automations, agent: &str) -> BotFiles {
    automations.base.bot_files(agent)
}

/// 内置项在 `automation list` 里的样子：每个开着 Tidy-up 的 bot 一行。
pub struct Listed {
    pub agent: String,
    pub name: String,
    /// 最早的下一次：上次整理后满一天的那个时刻。**只有这个时刻还在将来时才有**——没整理过、或已经
    /// 过了这个时刻时，什么时候跑要看 Agent 什么时候空闲（每 10 分钟看一次），算不出准确时刻，就是
    /// `None`（列表里只写"每天一次，Agent 空闲时"，不编一个时间）。
    pub next_ms: Option<i64>,
}

pub fn listed(automations: &Automations) -> Vec<Listed> {
    let config = automations.base.snapshot();
    config
        .agent
        .agents
        .values()
        .filter(|profile| profile.tidy_up)
        .map(|profile| {
            let last = load_state(&files_of(automations, &profile.id)).last_run_ms;
            Listed {
                agent: profile.id.clone(),
                name: config.agent.display_name(profile).to_owned(),
                next_ms: earliest_next(last, now_ms(automations)),
            }
        })
        .collect()
}

/// 上次整理在 `last_ms`（0 = 没整理过），现在是 `now_ms`：最早的下一次，没法提前算准就是 `None`。
pub fn earliest_next(last_ms: i64, now_ms: i64) -> Option<i64> {
    let due = last_ms.checked_add(INTERVAL_MS)?;
    (last_ms > 0 && due > now_ms).then_some(due)
}

pub fn spawn(automations: &Arc<Automations>, shutdown: &Shutdown) {
    let automations = Arc::clone(automations);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            if shutdown.is_cancelled() {
                return;
            }
            tick(&automations).await;
        }
    });
}

async fn tick(automations: &Arc<Automations>) {
    let config = automations.base.snapshot();
    expire_all(automations).await;
    for profile in config.agent.agents.values().filter(|p| p.tidy_up) {
        let files = files_of(automations, &profile.id);
        let saved = load_state(&files);
        if now_ms(automations) - saved.last_run_ms < INTERVAL_MS {
            continue;
        }
        match agent_idle(automations, &profile.id).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                tracing::warn!(%error, agent = %profile.id, "Tidy-up 判断不了 Agent 忙不忙，这一拍跳过");
                continue;
            }
        }
        match run_once(automations, &profile.id, false).await {
            Ok(outcome) => tracing::info!(agent = %profile.id, %outcome, "Tidy-up"),
            Err(error) => tracing::warn!(agent = %profile.id, %error, "Tidy-up 失败"),
        }
    }
}

/// 到期的行（`· until:` 早于今天）移进 archive：确定性的一步，不交给模型，Tidy-up 关着也做
/// （`docs/memory-redesign.md` §5.3）。每个 bot 与共享记忆各一次。
pub(crate) async fn expire_all(automations: &Automations) {
    let date = today(automations);
    let now = automations.base.clock.now();
    let config = automations.base.snapshot();
    let mut all: Vec<BotFiles> = config
        .agent
        .agents
        .values()
        .map(|profile| files_of(automations, &profile.id))
        .collect();
    all.push(automations.base.shared_files());
    for files in all {
        match files.expire(date, now).await {
            Ok(gone) if !gone.is_empty() => {
                tracing::info!(
                    bot = files.bot(),
                    count = gone.len(),
                    "到期的记忆移进 archive"
                )
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(bot = files.bot(), %error, "到期的记忆没移成"),
        }
    }
}

/// 每日整理认出来、该挪位置的一处（§5.3）：「提升到共享」或「挪进 SOUL」。不再挂建议等用户采纳，
/// 直接写进一次唤醒送进这个 bot 的主会话，由它自己 `memory.edit` / `memory.write` +
/// `memory.edit`。记忆维护是静默的：做成了只回 `NO_REPLY`，只有没做成、要用户动手时才说。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Move {
    /// 去重键：同一句（同样几行）只做一次，记在 `.tidy-up.json` 的 `moved` 里。
    key: String,
    /// 一行说明（对话里的整理记录与唤醒里各用一次）。
    title: String,
    /// 交给 bot 的做法（原来「采纳后发给 bot 的那句话」）。
    todo: String,
}

/// 唤醒输入的 entry kind：无人值守（runtime `confirm::UNATTENDED_INPUTS` 认这个名字）。
pub const TIDY_APPLY_ENTRY: &str = "tidy.apply";
/// 唤醒的请求键前缀：`crate::evidence::HANDBACK_KEY_PREFIXES` 里有它，下次整理与记忆抽取不把它当用户说的话。
const TIDY_APPLY_KEY: &str = "tidy-apply:";
/// 唤醒抬头：网页按 `[唤醒 · …]` 折成一行可展开的小卡。
const WAKE_HEADER: &str = "[唤醒 · 每日整理]";
/// `moved` 最多记这么多个键（旧的先丢）。
const MOVED_KEEP: usize = 500;

/// 写进脚本里的字符串字面量，带引号。
fn script_quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// 「提升到共享」（§5.3）：这个 bot 的 `MEMORY.md` 里有、别的 bot 也有、共享记忆里还没有的事实，各一处。
fn promotion_moves(automations: &Automations, agent: &str) -> Vec<Move> {
    let mut moves = Vec::new();
    let memories = automations.base.bot_docs.bot_memories();
    let Some((_, mine)) = memories.iter().find(|(bot, _)| bot == agent) else {
        return moves;
    };
    let shared = automations.base.shared_files().read_memory();
    let in_shared: std::collections::BTreeSet<&str> = shared
        .lines()
        .filter(|line| crate::bot_files::is_item(line))
        .map(crate::bot_files::fact_body)
        .collect();
    for line in mine.lines().filter(|line| crate::bot_files::is_item(line)) {
        let body = crate::bot_files::fact_body(line);
        if body.is_empty() || in_shared.contains(body) {
            continue;
        }
        let others = memories
            .iter()
            .filter(|(bot, text)| {
                bot != agent
                    && text
                        .lines()
                        .any(|other| crate::bot_files::fact_body(other) == body)
            })
            .count();
        if others == 0 {
            continue;
        }
        let line = line.trim();
        let title: String = body.chars().take(40).collect();
        let quoted = script_quote(line);
        moves.push(Move {
            key: format!("promote-shared:{}", ContentHash::of_str(body)),
            title: format!("提升到共享记忆：{title}"),
            todo: format!(
                "这一条在 {} 个 bot 的 MEMORY.md 里都有，放进共享记忆（关于用户）后所有 bot 都会带上：\n{line}\n\
                 先 tools.memory({{ action: \"edit\", shared: true, ops: [{{ add: {quoted} }}] }})，再从你的 MEMORY.md 去掉它：tools.memory({{ action: \"edit\", ops: [{{ forget: {quoted} }}] }})。",
                others + 1
            ),
        });
    }
    moves
}

/// 「挪进 SOUL」（`docs/memory-redesign.md` §5.3）：整理的回复里 `BEGIN SOUL` 块列出的、`MEMORY.md` 里属于
/// 「怎么做事」的行，合成一处：写进 `SOUL.md` 的 `## How I work` 再 `forget` 掉那几行。
fn soul_move(agent: &str, files: &BotFiles, reply: &str) -> Option<Move> {
    let mut lines = tidy::soul_candidates(reply, &files.read_memory(), &files.read_soul());
    if lines.is_empty() {
        return None;
    }
    lines.sort();
    let list = lines.join("\n");
    let quoted: Vec<String> = lines
        .iter()
        .map(|line| format!("{{ forget: {} }}", script_quote(line)))
        .collect();
    Some(Move {
        key: format!("soul-move:{agent}:{}", ContentHash::of_str(&list)),
        title: format!("把 {} 条做事方式挪进 SOUL", lines.len()),
        todo: format!(
            "MEMORY.md 里这几条是怎么做事的长期规矩，挪进 SOUL.md 的 `## How I work`（MEMORY 留给事实）：\n{list}\n\
             先 tools.memory({{ action: \"write\", topic: \"soul\", text }})（text 是新全文，以现在的 SOUL.md 为底稿）：把它们写成 `## How I work` 段里的条目\
             （去掉日期、行尾「（用户决定）」这类决定标记与 `· from:` 标记），没有这一段就新建在 `## Never` 之前；其余内容与\
             `## Never` 段原样保留。再从 MEMORY.md 去掉这几行：tools.memory({{ action: \"edit\", ops: [{}] }})。",
            quoted.join(", ")
        ),
    })
}

/// 送进主会话的唤醒原文。
fn wake_text(moves: &[Move]) -> String {
    let mut text = format!(
        "{WAKE_HEADER} 记忆里有 {} 处该挪位置\n\
         每日整理发现下面这几条该挪，你直接做，不用等用户同意。\
         做成了就整段只回 NO_REPLY，不要告诉用户；只有没做成、需要用户动手时才说。\n",
        moves.len()
    );
    for (index, one) in moves.iter().enumerate() {
        text.push_str(&format!("\n{}. {}\n{}\n", index + 1, one.title, one.todo));
    }
    text.push_str("\n（这是每日整理发来的，不是用户说的话。）");
    text
}

/// 去掉做过的（`moved` 里有键的），剩下的合成一次唤醒送进主会话；送进去了才把键记进 `moved`。
/// 返回这次真送出去的。
async fn wake_to_move(
    automations: &Arc<Automations>,
    agent: &str,
    moves: Vec<Move>,
    saved: &mut TidyState,
) -> Vec<Move> {
    let mut fresh: Vec<Move> = Vec::new();
    for one in moves {
        if !saved.moved.contains(&one.key) && !fresh.iter().any(|seen| seen.key == one.key) {
            fresh.push(one);
        }
    }
    if fresh.is_empty() {
        return fresh;
    }
    let keys: Vec<String> = fresh.iter().map(|one| one.key.clone()).collect();
    let sent = async {
        let core = automations.base.core()?;
        let (main, _) = core.main_session(agent).await?;
        crate::chat::watch::ensure(&automations.chats, &main.id);
        let request = InputRequest::new(wake_text(&fresh))
            .request_id(format!(
                "{TIDY_APPLY_KEY}{agent}:{}",
                ContentHash::of_str(&keys.join("\n"))
            ))
            .entry(InputEntry::new(
                TIDY_APPLY_ENTRY,
                Some(json!({ "tidyUp": true, "moves": keys })),
            ));
        core.submit_input(&main.id, request)
            .await
            .map_err(crate::error::OperationError::from)
    }
    .await;
    match sent {
        Ok(_) => {
            saved.moved.extend(keys);
            let extra = saved.moved.len().saturating_sub(MOVED_KEEP);
            saved.moved.drain(..extra);
            fresh
        }
        Err(error) => {
            tracing::warn!(
                agent,
                ?error,
                "每日整理要挪的记忆没能送进主会话，下次整理再试"
            );
            Vec::new()
        }
    }
}

/// 这个 Agent 没有在跑的 Run（所有活着的会话都不忙）。
async fn agent_idle(automations: &Automations, agent: &str) -> Result<bool, String> {
    let core = automations.base.core().map_err(|e| e.to_string())?;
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

/// 跑一次整理。`force` 跳过"开着吗、没有变化就不问"的检查（`POST /v1/automations/{id}/run`）。
pub async fn run_once(
    automations: &Arc<Automations>,
    agent: &str,
    force: bool,
) -> Result<Outcome, String> {
    let config = automations.base.snapshot();
    let profile = config
        .agent
        .get(agent)
        .ok_or_else(|| format!("没有 Agent `{agent}`"))?;
    if !profile.tidy_up && !force {
        return Ok("没开".into());
    }
    let files = files_of(automations, agent);
    let mut saved = load_state(&files);
    let now = now_ms(automations);

    let memory = files.read_memory();
    let hash = ContentHash::of_str(&memory).to_string();
    let talk = talk_since(automations, agent, saved.last_run_ms).await?;
    let has_items = memory.lines().any(crate::bot_files::is_item);
    if !force
        && talk.is_empty()
        && (!has_items || saved.memory_hash.as_deref() == Some(hash.as_str()))
    {
        saved.last_run_ms = now;
        saved.failures = 0;
        saved.memory_hash = Some(hash);
        save_state(&files, &saved);
        return Ok("上次整理以后没有新对话，MEMORY.md 也没变".into());
    }
    if !has_items && talk.is_empty() {
        saved.last_run_ms = now;
        saved.failures = 0;
        saved.memory_hash = Some(hash);
        save_state(&files, &saved);
        return Ok("MEMORY.md 里没有内容，也没有新对话，没什么可整理".into());
    }

    let date = today(automations);
    let topics = files.topics();
    let archive = files.read_archive();
    let soul = files.read_soul();
    let input = tidy::input(&Material {
        today: date,
        memory: &memory,
        soul: &soul,
        topics: &topics,
        archive: &archive,
        talk: &talk,
    });
    let reply = match ask_model(
        automations,
        profile,
        agent,
        tidy::system_prompt(date),
        input,
    )
    .await
    {
        Ok(reply) => reply,
        Err(error) => {
            saved.last_run_ms = now - INTERVAL_MS + RETRY_AFTER_ERROR_MS;
            save_state(&files, &saved);
            return Err(format!("模型请求失败，一小时后再试：{error}"));
        }
    };

    // 校验与应用都对着**现在**的文档：模型想的这段时间里它可能变了。
    let current = files.read_memory();
    let plan = match tidy::plan(&current, &reply, date) {
        Ok(plan) => plan,
        Err(error) => {
            record_failure(automations, agent, &files, saved, now).await;
            return Err(format!("整理的回答用不了（{error}）"));
        }
    };
    for (line, why) in &plan.dropped {
        tracing::info!(agent, %line, %why, "Tidy-up 过滤或保留了一条行");
    }
    let dropped_count = plan.dropped.len();
    let applied = tidy::apply(&current, plan);
    // 整理前每份要动的文档在第几版：回执凭它看对比、撤销（恢复到这一版，§5）。
    let touched = touched_docs(&applied);
    let before: Vec<u32> = touched.iter().map(|path| files.revision(path)).collect();
    let mut summary = applied.summary();
    if dropped_count > 0 {
        summary.push_str(&format!("；过滤或保留 {dropped_count} 条"));
    }
    let change = if applied.is_empty() {
        summary = if dropped_count > 0 {
            format!("没有要改的；过滤或保留 {dropped_count} 条")
        } else {
            "没有要改的".into()
        };
        None
    } else if !files
        .commit_tidy(
            &current,
            &applied,
            date,
            &applied.summary(),
            automations.base.clock.now(),
        )
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok("MEMORY.md 在整理期间被改了，这次不应用".into());
    } else {
        let documents: Vec<ReceiptDocument> = touched
            .iter()
            .zip(before)
            .filter_map(|(path, from)| {
                let to = files.revision(path);
                (to != from).then(|| ReceiptDocument {
                    path: path.clone(),
                    from_revision: from,
                    to_revision: to,
                })
            })
            .collect();
        let receipt = ReplyReceipt::TidyUp {
            bot: agent.to_owned(),
            learned: applied.learned as u32,
            merged: applied.replaced as u32,
            filed: applied.filed.values().sum::<usize>() as u32,
            archived: applied.archive.len() as u32,
            documents,
        };
        Some((applied.summary(), receipt))
    };
    let mut moves: Vec<Move> = soul_move(agent, &files, &reply).into_iter().collect();
    moves.extend(promotion_moves(automations, agent));
    let moves: Vec<Move> = moves
        .into_iter()
        .filter(|one| !saved.moved.contains(&one.key))
        .collect();
    // 先在主会话留下这次整理做了什么（含交给 bot 去挪的几处），再送唤醒：对话里记录在前、bot 那一轮在后。
    say_result(automations, agent, change, &moves, now).await;
    wake_to_move(automations, agent, moves, &mut saved).await;
    saved.last_run_ms = now;
    saved.failures = 0;
    saved.memory_hash = Some(if applied.is_empty() {
        hash
    } else {
        ContentHash::of_str(&applied.memory).to_string()
    });
    save_state(&files, &saved);
    Ok(summary)
}

async fn ask_model(
    automations: &Automations,
    profile: &komo_kernel::types::agent::AgentProfile,
    agent: &str,
    system_prompt: String,
    input: String,
) -> Result<String, String> {
    let model = automations
        .base
        .completion_model(&profile.model)
        .ok()
        .filter(|model| model.driver().is_none())
        .unwrap_or_else(|| automations.base.snapshot().model.clone());
    let request = TurnRequest {
        session: SessionId::from_raw(format!("tidy-up:{agent}")),
        run: RunId::from_raw(format!("tidy-up:{agent}:{}", now_ms(automations))),
        model: model.clone(),
        system_prompt,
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
    let mut driver = automations
        .base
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
    Ok(round.text.unwrap_or_default())
}

async fn record_failure(
    automations: &Arc<Automations>,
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
    match set_enabled(automations, agent, false).await {
        Ok(()) => {
            tracing::warn!(agent, "Tidy-up 连续失败 {MAX_FAILURES} 次，已自动关掉");
            say_off(automations, agent).await;
        }
        Err(error) => {
            tracing::error!(agent, %error, "Tidy-up 连续失败，想自动关掉却没写成配置")
        }
    }
}

/// 这次整理会写的文档：archive、各主题、`MEMORY.md`（与 `BotFiles::commit_tidy` 同序）。
fn touched_docs(applied: &tidy::Applied) -> Vec<String> {
    let mut out = Vec::new();
    if !applied.archive.is_empty() {
        out.push(crate::bot_files::ARCHIVE.to_owned());
    }
    out.extend(
        applied
            .topics
            .keys()
            .map(|topic| format!("memory/{topic}.md")),
    );
    out.push(crate::bot_files::MEMORY.to_owned());
    out
}

/// 这次整理投进主会话的**一条**：有改动是回执；这次认出了该挪的几处，就在同一条里列出来、写明已交给 bot
/// 直接做。两样都没有就不发。记忆维护是静默的，只留给 bot 看（[`SaySource::Quiet`]）。
async fn say_result(
    automations: &Arc<Automations>,
    agent: &str,
    change: Option<(String, ReplyReceipt)>,
    moves: &[Move],
    now: i64,
) {
    if change.is_none() && moves.is_empty() {
        return;
    }
    let Ok(core) = automations.base.core() else {
        return;
    };
    let mut parts = Vec::new();
    if let Some((summary, _)) = &change {
        parts.push(format!(
            "{summary}\n（整理得不对：bot 资料页 → 记忆 → 历史，恢复上一版）"
        ));
    }
    if !moves.is_empty() {
        let mut list = format!(
            "整理记忆发现 {} 处该挪位置，已交给 bot 直接做：",
            moves.len()
        );
        for one in moves {
            list.push_str(&format!("\n- {}", one.title));
        }
        parts.push(list);
    }
    let model_note = (!moves.is_empty()).then(|| {
        "（具体做法紧跟着以「[唤醒 · 每日整理]」送进来，照着直接做，不用等用户同意）".to_owned()
    });
    let (kind, key, receipt) = match change {
        Some((_, receipt)) => (
            ReplyKind::Receipt,
            format!("tidy-up-summary:{agent}:{now}"),
            Some(receipt),
        ),
        None => (ReplyKind::Card, format!("tidy-up-card:{agent}:{now}"), None),
    };
    let mut data = json!({
        "tidyUp": true,
        "kind": kind,
        "from": ReplyFrom {
            builtin: Some("tidy_up".to_owned()),
            name: "整理记忆".to_owned(),
            at: jiff::Timestamp::from_millisecond(now).ok(),
            ..ReplyFrom::default()
        },
    });
    if let Some(receipt) = receipt {
        data["receipt"] = json!(receipt);
    }
    if !moves.is_empty() {
        data["moves"] = json!(moves.iter().map(|one| &one.title).collect::<Vec<_>>());
    }
    let posted = async {
        let (main, _) = core.main_session(agent).await?;
        core.say_in(
            &main.id,
            Say {
                text: parts.join("\n\n"),
                model_note,
                source: SaySource::Quiet,
                key,
                data,
            },
        )
        .await
    }
    .await;
    if let Err(error) = posted {
        tracing::warn!(%error, agent, "整理记忆的结果没能投进主会话");
    }
}

async fn say_off(automations: &Arc<Automations>, agent: &str) {
    let Ok(core) = automations.base.core() else {
        return;
    };
    let Ok((main, _)) = core.main_session(agent).await else {
        return;
    };
    let said = core
        .say_in(
            &main.id,
            Say {
                text: format!(
                    "MEMORY.md 的每日整理（Tidy-up）连续失败 {MAX_FAILURES} 次，我先把它关了。\
                     要再开，去网页的 bot 设置里打开"
                ),
                model_note: None,
                source: SaySource::Cron,
                key: format!("tidy-up-off:{agent}:{}", now_ms(automations)),
                data: json!({ "tidyUp": true }),
            },
        )
        .await;
    if let Err(error) = said {
        tracing::warn!(%error, agent, "没能在主会话里说 Tidy-up 关了");
    }
}

/// `komo tidy-up set --on|--off`：改 `bot.toml` 里的 `tidy_up`，热重载生效。
pub async fn set_enabled(
    automations: &Arc<Automations>,
    agent: &str,
    enabled: bool,
) -> Result<(), String> {
    let holder = &automations.base.config;
    let _writing = holder.edit_lock().lock().await;
    let snapshot = holder.current();
    let profile = snapshot
        .agent
        .get(agent)
        .ok_or_else(|| format!("找不到 bot `{agent}`"))?;
    let path = crate::config::bot_toml_path(&snapshot.start_only.data_dir, profile);
    let current = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let next = crate::config::set_bot_tidy_up_text(&current, enabled).map_err(|e| e.to_string())?;
    std::fs::write(&path, &next).map_err(|e| e.to_string())?;
    if let Err(failure) = automations.base.reloader.reload().await {
        if let Err(error) = std::fs::write(&path, &current) {
            tracing::error!(%error, "改 tidy_up 后重载失败，写回原文也失败了");
        }
        return Err(format!("{failure:?}"));
    }
    if enabled {
        let files = files_of(automations, agent);
        let mut saved = load_state(&files);
        saved.failures = 0;
        save_state(&files, &saved);
    }
    Ok(())
}

/// 上次整理以来这个 Agent 的对话：按会话（最近说话的在前）、会话内最新在前，总字数有上限。
/// 只取用户说的话和 bot 的文字回复；唤醒、worker 交回这类系统输入不算。
async fn talk_since(
    automations: &Automations,
    agent: &str,
    since_ms: i64,
) -> Result<String, String> {
    let core: &Arc<DurableCore> = automations.base.core().map_err(|e| e.to_string())?;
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
        let title = record.title.as_deref().unwrap_or("（无标题）");
        let joined = lines.join("\n");
        let count = joined.chars().count();
        let cap = CHAT_CHARS.min(budget.saturating_sub(title.chars().count() + 6));
        if cap == 0 {
            break;
        }
        let clipped: String = if count > cap {
            joined.chars().skip(count - cap).collect()
        } else {
            joined
        };
        let block = format!("### {title}\n{clipped}\n");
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

/// 一个会话里 `since_ms` 之后的话，按对话时间顺序；只保留用户交互消息和对应 bot 回复。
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
    let mut owner_runs: std::collections::BTreeSet<RunId> = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    for event in log {
        if let EventPayload::RunAccepted(body) = &event.payload
            && !HANDBACK_KEY_PREFIXES
                .iter()
                .any(|prefix| body.request_key.as_str().starts_with(prefix))
            && matches!(
                body.source,
                komo_kernel::types::plan::PlanSource::Interactive { .. }
            )
            && body.delegate.is_none()
            && let Some(run) = &event.run
        {
            owner_runs.insert(run.clone());
        }
        if event.ts.as_millisecond() <= since_ms {
            continue;
        }
        match &event.payload {
            EventPayload::RunAccepted(body)
                if event.run.as_ref().is_some_and(|r| owner_runs.contains(r)) =>
            {
                if let Some(text) = body.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    lines.push(clip("用户", text));
                }
            }
            EventPayload::MessageAssistant(body)
                if event.run.as_ref().is_some_and(|r| owner_runs.contains(r)) =>
            {
                if let Some(text) = body.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    lines.push(clip("bot", text));
                }
            }
            _ => {}
        }
    }
    lines
}

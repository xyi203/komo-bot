//! 主动看看（Look around）的业务：每个 bot 一个内置 cron 作业（`sync_jobs` 随配置建 / 改 / 删）、
//! 每次运行的提示（`build_prompt`）、收尾投建议卡（`post_card`）与 `komo suggest` 的各个操作。
//! 作业标识的纯判定在 `crate::builtin_jobs`；改 bot 配置的 `set` 在 `bot::look_around`；预检与降频在
//! `look_around_precheck`。

use std::sync::Arc;

use jiff::Timestamp;
use komo_kernel::cron::{
    CronJob, JobStatus, NotifyPolicy, OverlapPolicy, TimeZone, Trigger, next_occurrence,
};
use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::protocol::http::{
    CallerIdentity, CommandReply, ErrorCode, SuggestionActReply, SuggestionAddRequest,
    SuggestionListResponse,
};
use komo_kernel::traits::SuggestionAddOutcome;
use komo_kernel::types::agent::AgentProfile;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::suggestion::SuggestionStatus;
use komo_runtime::cron::JiffZoneResolver;
use komo_runtime::durable::harness::{CliCaller, Harness};

use super::Automations;
use crate::builtin_jobs::{agent_of_look_around_job, is_look_around_source, look_around_job_id};
use crate::chat::sessions::SessionError;
use crate::chat::submit::InputRequest;
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};
use crate::secrets::looks_like_secret;

pub const MAX_SUGGESTIONS_PER_RUN: usize = 3;

/// 主动看看按用户时区排（`[owner] timezone`，没写是系统时区）。
pub fn local_timezone(snapshot: &komo_kernel::protocol::config::ConfigSnapshot) -> TimeZone {
    crate::owner_time::owner_timezone(snapshot)
}

fn summary_prompt(profile: &AgentProfile) -> String {
    match profile.look_around.focus.as_deref() {
        Some(focus) if !focus.trim().is_empty() => format!("主动看看：{focus}"),
        _ => "主动看看：检查待用户处理、卡住检查、未答问题与闲置 Item".into(),
    }
}

fn desired_job(
    agent_id: &str,
    profile: &AgentProfile,
    single_agent: bool,
    tz: &TimeZone,
) -> CronJob {
    CronJob {
        id: look_around_job_id(agent_id),
        name: if single_agent {
            "主动看看".into()
        } else {
            format!("主动看看（{}）", profile.name)
        },
        version: 1,
        trigger: Trigger::Cron {
            expr: profile.look_around.cron_expr().to_owned(),
            tz: tz.clone(),
        },
        prompt: summary_prompt(profile),
        command: None,
        precheck: None,
        workdir: profile.workspace.clone(),
        status: if profile.look_around.enabled {
            JobStatus::Active
        } else {
            JobStatus::Paused
        },
        overlap: OverlapPolicy::Skip,
        model: None,
        effort: None,
        skills: Vec::new(),
        max_rounds: None,
        notify: NotifyPolicy::Never,
        next_run_at: None,
        last_error: None,
        item: None,
        once: false,
        until: None,
        wake: None,
        bot: None,
    }
}

pub async fn sync_jobs(automations: &Automations) {
    let base = &automations.base;
    let snapshot = base.snapshot();
    let tz = local_timezone(&snapshot);
    let zones = JiffZoneResolver::new();
    let now = base.clock.now();
    let single = snapshot.agent.agents.len() == 1;

    for (agent_id, profile) in &snapshot.agent.agents {
        let mut desired = desired_job(agent_id, profile, single, &tz);
        let existing = match base.cron.get(&desired.id).await {
            Ok(existing) => existing,
            Err(error) => {
                tracing::warn!(%error, agent = %agent_id, "读不出主动看看定时配置");
                continue;
            }
        };
        match existing {
            None => {
                if desired.status == JobStatus::Active {
                    desired.next_run_at = next_at(&desired.trigger, now, &zones);
                }
                if let Err(error) = base.cron.put(desired).await {
                    tracing::warn!(%error, agent = %agent_id, "写入主动看看内置定时失败");
                }
            }
            Some(current) => {
                let def_changed = current.name != desired.name
                    || current.trigger != desired.trigger
                    || current.prompt != desired.prompt
                    || current.workdir != desired.workdir
                    || current.notify != desired.notify;
                if def_changed {
                    desired.version = current.version;
                    if desired.status == JobStatus::Active {
                        desired.next_run_at = next_at(&desired.trigger, now, &zones);
                    }
                    if let Err(error) = base.cron.put(desired).await {
                        tracing::warn!(%error, agent = %agent_id, "更新主动看看内置定时失败");
                    }
                } else if current.status != desired.status {
                    let next = if desired.status == JobStatus::Active {
                        next_at(&current.trigger, now, &zones)
                    } else {
                        None
                    };
                    if let Err(error) = base
                        .cron
                        .advance(&current.id, next, desired.status, None)
                        .await
                    {
                        tracing::warn!(%error, agent = %agent_id, "切换主动看看启停失败");
                    }
                }
            }
        }
    }

    if let Ok(jobs) = base.cron.list().await {
        for job in jobs {
            if let Some(agent_id) = agent_of_look_around_job(job.id.as_str())
                && !snapshot.agent.agents.contains_key(agent_id)
            {
                let _ = base.cron.remove(&job.id).await;
            }
        }
    }
}

fn next_at(trigger: &Trigger, now: Timestamp, zones: &JiffZoneResolver) -> Option<Timestamp> {
    match next_occurrence(trigger, now, zones) {
        Ok(next) => next,
        Err(error) => {
            tracing::warn!(%error, "计算主动看看下次运行时间失败");
            None
        }
    }
}

pub async fn build_prompt(automations: &Automations, agent_id: &str) -> String {
    let base = &automations.base;
    let snapshot = base.snapshot();
    let focus = snapshot
        .agent
        .get(agent_id)
        .and_then(|profile| profile.look_around.focus.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty());

    let focus_block = match focus {
        Some(custom) => format!("本次重点关注：{custom}"),
        None => "重点查看：等用户的事（请他评审的 PR、他工作上挂了的检查、问他的问题、他答应过的跟进），以及闲置的 Item（in-progress 但没有活着的任务或唤醒）。".into(),
    };

    let history = base
        .suggestions
        .list(Some(agent_id), true)
        .await
        .unwrap_or_default();

    let mut pending = Vec::new();
    let mut accepted = Vec::new();
    let mut dismissed = Vec::new();
    for item in history {
        match item.status {
            // 用户打字回答，没有按钮把它标成采纳或否掉，说过的会一直停在 pending：只带最近的。
            SuggestionStatus::Pending if pending.len() < 20 => {
                pending.push(format!("- {}（原因：{}）", item.title, item.why));
            }
            SuggestionStatus::Accepted if accepted.len() < 20 => {
                accepted.push(format!("- {}", item.title));
            }
            SuggestionStatus::Dismissed if dismissed.len() < 50 => {
                dismissed.push(format!("- {}（原因：{}）", item.title, item.why));
            }
            _ => {}
        }
    }

    let mut out = format!(
        "这是一次只读的「主动看看」（Look around）。\n\
         {focus_block}\n\n\
         规则：\n\
         1. 当前在 read-only 沙箱中，能用的只有：tools.item 的 list 和 suggest、tools.task 的 list，以及只读命令 git log|show|diff|status、gh pr view|list|checks|diff、gh issue|run view|list；命令可用 ; && || 连接，禁用管道、$(...)、重定向。被拒不要重试。\n\
         2. 最多提 {MAX_SUGGESTIONS_PER_RUN} 条建议，每条用：\n\
            tools.item({{ action: \"suggest\", title: \"短标题\", why: \"一句话说明为什么是现在\", ask: \"用户会发给你的那句话\", link?: 网址, id?: 事项 }})\n\
         3. 没有值得现在提醒用户的事就直接回复 NO_REPLY 结束，不要凑数。"
    );

    if !pending.is_empty() {
        out.push_str("\n\n已经跟用户提过的（不要重复提，换措辞也不行；只有情况有了新变化才再说，并说清变在哪）：\n");
        out.push_str(&pending.join("\n"));
    }
    if !accepted.is_empty() {
        out.push_str("\n\n用户以前采纳过的建议类型：\n");
        out.push_str(&accepted.join("\n"));
    }
    if !dismissed.is_empty() {
        out.push_str("\n\n用户已经否掉的建议（换任何措辞都不要再提）：\n");
        out.push_str(&dismissed.join("\n"));
    }

    out
}

/// 主动看看一次运行收尾：这一次提的、还待处理的建议合成**一张**建议卡，投进这个 bot 主会话的末尾
/// （`docs/redesign-product.md` §5、D3）。没提建议（回了 NO_REPLY）什么都不投；关联键是这次 Run，
/// 重启后看客重挂也只投一次。采纳 / 忽略沿用 `komo suggest` 的接口，卡里只带建议 id。
pub(crate) async fn post_card(
    automations: &Arc<Automations>,
    watched: &crate::automation::watch::Watched,
) {
    let Some(agent) = agent_of_look_around_job(watched.job.as_str()) else {
        return;
    };
    let suggestions = match automations.base.suggestions.list(Some(agent), false).await {
        Ok(all) => all,
        Err(error) => {
            tracing::warn!(%error, agent, "读不出这次主动看看的建议，建议卡没投");
            return;
        }
    };
    let mine: Vec<_> = suggestions
        .into_iter()
        .filter(|s| s.run_id == watched.run.as_str())
        .collect();
    if mine.is_empty() {
        return;
    }
    let Ok(core) = automations.base.core() else {
        return;
    };
    let text = card_text(&mine);
    let ids: Vec<String> = mine.iter().map(|s| s.id.clone()).collect();
    let posted = async {
        let (main, _) = core.main_session(agent).await?;
        core.say_in(
            &main.id,
            crate::chat::chats::say::Say {
                text,
                model_note: Some(card_note(&mine)),
                source: crate::chat::chats::say::SaySource::Cron,
                key: format!("look-around-card:{}", watched.run),
                data: serde_json::json!({
                    "job": watched.job,
                    "run": watched.run,
                    "session": watched.session,
                    "kind": komo_kernel::types::reply::ReplyKind::Card,
                    "from": crate::automation::watch::routine_from(watched),
                    "card": komo_kernel::types::reply::ReplyCard::Suggestions {
                        bot: agent.to_owned(),
                        ids,
                    },
                }),
            },
        )
        .await
    }
    .await;
    if let Err(error) = posted {
        tracing::warn!(%error, agent, "主动看看的建议卡没能投进主会话");
    }
}

/// 对话里画成 bot 的一条普通消息，用户打字回答，所以不提功能名与按钮。
fn card_text(suggestions: &[komo_kernel::types::suggestion::Suggestion]) -> String {
    let (lead, close) = if suggestions.len() == 1 {
        (
            "我留意到一件事，可能现在该处理：",
            "要我做的话，跟我说一声就行。",
        )
    } else {
        ("我留意到几件事，可能现在该处理：", "想做哪个，直接跟我说。")
    };
    let mut out = lead.to_owned();
    for s in suggestions {
        out.push_str(&format!("\n- {}：{}", s.title, s.why));
    }
    // 空一行，不然 Markdown 把这句并进最后一条
    out.push_str("\n\n");
    out.push_str(close);
    out
}

/// 只给模型看：序号与 [`card_text`] 的行序一致，用户说「做第一个」才对得上。
fn card_note(suggestions: &[komo_kernel::types::suggestion::Suggestion]) -> String {
    let mut out = "（上面是你自己刚向用户提的建议，用户会直接用话回答。同意哪条，就照那条后面的请求去做；没同意的不要动手。"
        .to_owned();
    for (index, s) in suggestions.iter().enumerate() {
        out.push_str(&format!("\n{}. {}：{}", index + 1, s.title, s.ask));
    }
    out.push('）');
    out
}

fn non_empty(what: &str, raw: &str, max: usize) -> OperationResult<String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(OperationError::invalid(format!("{what}是空的")));
    }
    let chars = text.chars().count();
    if chars > max {
        return Err(OperationError::invalid(format!(
            "{what} {chars} 字，超过 {max}：写短一点"
        )));
    }
    if looks_like_secret(text) {
        return Err(OperationError::invalid(format!(
            "{what}里像是有密钥或令牌，不记：去掉后再写"
        )));
    }
    Ok(text.to_owned())
}

async fn resolve_caller(
    core: &DurableCore,
    identity: &CallerIdentity,
) -> OperationResult<CliCaller> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        OperationError::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(CliCaller {
        conversation: session.current_branch,
        run,
    })
}

/// 在正在跑的「主动看看」Run 里提交一条建议。
pub(crate) async fn add_suggestion(
    automations: &Automations,
    request: SuggestionAddRequest,
) -> OperationResult<CommandReply> {
    let base = &automations.base;
    let core = base.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    let session = core.session(request.caller.session.as_str()).await?;
    if !session.source.as_deref().is_some_and(is_look_around_source) {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "建议只能在「主动看看」的 Run 里提",
        ));
    }
    let live = Harness::live(&*core.storage, caller.conversation)
        .await
        .map_err(SessionError::from)?;
    if live.run.and_then(|run| run.inputs.first().copied()) != Some(caller.run) {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "调用方 Run 已结束：建议只能在正在跑的「主动看看」Run 里提",
        ));
    }

    let title = non_empty("标题", &request.title, 120)?;
    let why = non_empty("原因", &request.why, 400)?;
    let ask = non_empty("请求语", &request.ask, 1000)?;
    let link = request
        .link
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let item = request
        .item
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let agent = session
        .agent
        .clone()
        .unwrap_or_else(|| base.snapshot().agent.default_bot.clone());

    let outcome = base
        .suggestions
        .add(
            request.request_key.as_str(),
            &agent,
            request.caller.run.as_str(),
            &title,
            &why,
            &ask,
            link,
            item,
            MAX_SUGGESTIONS_PER_RUN,
            base.clock.now(),
        )
        .await
        .map_err(OperationError::from)?;

    match outcome {
        SuggestionAddOutcome::Created(s) | SuggestionAddOutcome::Deduplicated(s) => {
            Ok(CommandReply {
                text: format!("已提建议 #{}「{}」", s.handle, s.title),
                handle: Some(s.handle),
            })
        }
        SuggestionAddOutcome::RunLimitReached { count } => Err(OperationError::new(
            ErrorCode::Conflict,
            format!("这一次主动看看最多提 {MAX_SUGGESTIONS_PER_RUN} 条建议（已经提了 {count} 条）"),
        )),
    }
}

/// 列出建议。
pub(crate) async fn list_suggestions(
    automations: &Automations,
    agent: Option<&str>,
    all: bool,
) -> OperationResult<SuggestionListResponse> {
    let snapshot = automations.base.snapshot();
    let agent = match agent.map(str::trim).filter(|id| !id.is_empty()) {
        Some(wanted) => Some(
            snapshot
                .agent
                .resolve_ref(wanted)
                .map_err(|err| OperationError::invalid(err.to_string()))?
                .id
                .clone(),
        ),
        None => None,
    };
    let suggestions = automations
        .base
        .suggestions
        .list(agent.as_deref(), all)
        .await
        .map_err(OperationError::from)?;
    Ok(SuggestionListResponse { suggestions })
}

/// 采纳一条建议，并把请求语送进对应 bot 的主会话。
pub(crate) async fn accept_suggestion(
    automations: &Arc<Automations>,
    id: &str,
) -> OperationResult<SuggestionActReply> {
    let base = &automations.base;
    let existing = base
        .suggestions
        .get(id)
        .await
        .map_err(OperationError::from)?
        .ok_or_else(|| OperationError::not_found(format!("建议 {id}")))?;
    let suggestion = base
        .suggestions
        .decide(&existing.id, SuggestionStatus::Accepted, base.clock.now())
        .await
        .map_err(OperationError::from)?;

    let core = base.core()?;
    let (main, _) = core.main_session(&suggestion.agent).await?;
    crate::chat::watch::ensure(&automations.chats, &main.id);
    let accepted = core
        .submit_input(
            &main.id,
            InputRequest::new(suggestion.ask.clone())
                .request_id(format!("suggestion-accept:{}", suggestion.id)),
        )
        .await?;

    Ok(SuggestionActReply {
        text: format!("已采纳 #{}，已送进主会话", suggestion.handle),
        suggestion,
        session: Some(SessionId::from_raw(main.id)),
        run: Some(RunId::from_raw(accepted.run.as_str())),
    })
}

/// 忽略一条建议。
pub(crate) async fn dismiss_suggestion(
    automations: &Automations,
    id: &str,
) -> OperationResult<SuggestionActReply> {
    let base = &automations.base;
    let suggestion = base
        .suggestions
        .decide(id, SuggestionStatus::Dismissed, base.clock.now())
        .await
        .map_err(OperationError::from)?;
    Ok(SuggestionActReply {
        text: format!("已忽略 #{}，以后不再提类似建议", suggestion.handle),
        suggestion,
        session: None,
        run: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::types::suggestion::Suggestion;

    fn suggestion(title: &str, why: &str, ask: &str) -> Suggestion {
        Suggestion {
            id: title.into(),
            handle: "s1".into(),
            agent: "assistant".into(),
            run_id: "run".into(),
            title: title.into(),
            why: why.into(),
            ask: ask.into(),
            link: None,
            item: None,
            item_title: None,
            status: SuggestionStatus::Pending,
            created_at: Timestamp::UNIX_EPOCH,
            decided_at: None,
        }
    }

    #[test]
    fn one_suggestion_reads_as_a_single_thing_without_naming_the_feature() {
        let text = card_text(&[suggestion("评审 PR", "等了两天", "帮我看 PR")]);
        assert_eq!(
            text,
            "我留意到一件事，可能现在该处理：\n- 评审 PR：等了两天\n\n要我做的话，跟我说一声就行。"
        );
    }

    #[test]
    fn several_suggestions_are_listed_in_order_and_ask_which_one() {
        let text = card_text(&[
            suggestion("评审 PR", "等了两天", "帮我看 PR"),
            suggestion("修检查", "挂了", "帮我修检查"),
        ]);
        assert_eq!(
            text,
            "我留意到几件事，可能现在该处理：\n- 评审 PR：等了两天\n- 修检查：挂了\n\n想做哪个，直接跟我说。"
        );
    }

    #[test]
    fn the_model_note_carries_each_ask_under_the_same_number_as_the_message() {
        let note = card_note(&[
            suggestion("评审 PR", "等了两天", "帮我看 PR"),
            suggestion("修检查", "挂了", "帮我修检查"),
        ]);
        assert!(note.contains("\n1. 评审 PR：帮我看 PR"), "{note}");
        assert!(note.contains("\n2. 修检查：帮我修检查"), "{note}");
        assert!(!note.contains("采纳"), "{note}");
    }

    /// 没有按钮之后说过的建议一直是 pending：提示里要说明别再提，且只带最近的，不随时间越长越长。
    #[tokio::test]
    async fn the_prompt_lists_only_recent_suggestions_as_already_mentioned() {
        use crate::test_support::harness::{DEFAULT_BOT_ID, TestGateway};
        let gateway = TestGateway::start().await;
        let automations = gateway.state().automations();
        for index in 0..25 {
            automations
                .base
                .suggestions
                .add(
                    &format!("key-{index}"),
                    DEFAULT_BOT_ID,
                    &format!("run-{index}"),
                    &format!("建议<{index}>"),
                    "等了两天",
                    "帮我看看",
                    None,
                    None,
                    MAX_SUGGESTIONS_PER_RUN,
                    Timestamp::now(),
                )
                .await
                .unwrap();
        }
        let prompt = build_prompt(automations, DEFAULT_BOT_ID).await;
        assert!(prompt.contains("已经跟用户提过的（不要重复提"), "{prompt}");
        assert!(prompt.contains("建议<24>"), "{prompt}");
        assert!(!prompt.contains("建议<4>"), "{prompt}");
        assert_eq!(prompt.matches("建议<").count(), 20, "{prompt}");
    }
}

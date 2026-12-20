use std::sync::Arc;

use jiff::Timestamp;
use komo_config::LookAroundPatch;
use komo_kernel::cron::{
    CronJob, JobStatus, NotifyPolicy, OverlapPolicy, TimeZone, Trigger, next_occurrence,
};
use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::protocol::http::{
    CallerIdentity, CommandReply, ErrorCode, LookAroundSetRequest, SuggestionActReply,
    SuggestionAddRequest, SuggestionListResponse,
};
use komo_kernel::traits::SuggestionAddOutcome;
use komo_kernel::types::agent::{AgentProfile, ResolveBotError};
use komo_kernel::types::ids::{CronJobId, RunId, SessionId};
use komo_kernel::types::suggestion::SuggestionStatus;
use komo_runtime::durable::harness::{CliCaller, Harness};
use komo_runtime::scheduler::JiffZoneResolver;

use crate::app::App;
use crate::secrets::looks_like_secret;
use crate::service::durable::DurableCore;
use crate::service::durable::sessions::SessionError;
use crate::service::durable::submit::InputRequest;
use crate::service::error::{OperationError, OperationResult};

pub const LOOK_AROUND_JOB_PREFIX: &str = "look-around:";
pub const MAX_SUGGESTIONS_PER_RUN: usize = 3;

pub fn look_around_job_id(agent_id: &str) -> CronJobId {
    CronJobId::from_raw(format!("{LOOK_AROUND_JOB_PREFIX}{agent_id}"))
}

pub fn agent_of_look_around_job(job_id: &str) -> Option<&str> {
    job_id.strip_prefix(LOOK_AROUND_JOB_PREFIX)
}

pub fn is_look_around_source(source: &str) -> bool {
    source
        .strip_prefix("cron:")
        .is_some_and(|id| id.starts_with(LOOK_AROUND_JOB_PREFIX))
}

pub fn is_builtin_job(job_id: &str) -> bool {
    job_id.starts_with(LOOK_AROUND_JOB_PREFIX)
}

/// 主动看看按用户时区排（`[owner] timezone`，没写是系统时区）。
pub fn local_timezone(snapshot: &komo_kernel::protocol::config::ConfigSnapshot) -> TimeZone {
    super::owner_time::owner_timezone(snapshot)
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
    }
}

pub async fn sync_jobs(state: &crate::app::App) {
    let snapshot = state.snapshot();
    let tz = local_timezone(&snapshot);
    let zones = JiffZoneResolver::new();
    let now = state.clock.now();
    let single = snapshot.agent.agents.len() == 1;

    for (agent_id, profile) in &snapshot.agent.agents {
        let mut desired = desired_job(agent_id, profile, single, &tz);
        let existing = match state.cron.get(&desired.id).await {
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
                if let Err(error) = state.cron.put(desired).await {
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
                    if let Err(error) = state.cron.put(desired).await {
                        tracing::warn!(%error, agent = %agent_id, "更新主动看看内置定时失败");
                    }
                } else if current.status != desired.status {
                    let next = if desired.status == JobStatus::Active {
                        next_at(&current.trigger, now, &zones)
                    } else {
                        None
                    };
                    if let Err(error) = state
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

    if let Ok(jobs) = state.cron.list().await {
        for job in jobs {
            if let Some(agent_id) = agent_of_look_around_job(job.id.as_str())
                && !snapshot.agent.agents.contains_key(agent_id)
            {
                let _ = state.cron.remove(&job.id).await;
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

pub async fn build_prompt(state: &App, agent_id: &str) -> String {
    let snapshot = state.snapshot();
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

    let history = state
        .suggestions
        .list(Some(agent_id), true)
        .await
        .unwrap_or_default();

    let mut pending = Vec::new();
    let mut accepted = Vec::new();
    let mut dismissed = Vec::new();
    for item in history {
        match item.status {
            SuggestionStatus::Pending => {
                pending.push(format!(
                    "- [{}] {}（原因：{}）",
                    item.handle, item.title, item.why
                ));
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
         1. 当前在 read-only 沙箱中，只允许白名单只读命令：komo item list|show、komo worker list|status、komo automation list|show、komo bg list、git log|show|diff|status、gh pr view|list|checks|diff、gh issue|run view|list，以及 komo suggest add；可用 ; && || 连接，禁用管道、$(...)、重定向。被拒不要重试。\n\
         2. 最多提 {MAX_SUGGESTIONS_PER_RUN} 条建议，每条用：\n\
            komo suggest add --title \"短标题\" --why \"一句话说明为什么是现在\" --ask \"用户会发给你的那句话\" [--link URL] [--item ID]\n\
         3. 没有值得现在提醒用户的事就直接回复 NO_REPLY 结束，不要凑数。"
    );

    if !pending.is_empty() {
        out.push_str("\n\n仍在建议列表里（情况仍成立才用同一标题再提）：\n");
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
    state: &std::sync::Arc<App>,
    watched: &crate::app::automation::watch::Watched,
) {
    let Some(agent) = agent_of_look_around_job(watched.job.as_str()) else {
        return;
    };
    let suggestions = match state.suggestions.list(Some(agent), false).await {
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
    let Ok(core) = state.core() else { return };
    let text = card_text(&mine);
    let ids: Vec<String> = mine.iter().map(|s| s.id.clone()).collect();
    let posted = async {
        let (main, _) = core.main_session(agent).await?;
        core.say_in(
            &main.id,
            crate::service::durable::chats::say::Say {
                text,
                model_note: Some(
                    "（这是主动看看提的建议；用户采纳时会把建议里的那句话发给你）".to_owned(),
                ),
                source: crate::service::durable::chats::say::SaySource::Cron,
                key: format!("look-around-card:{}", watched.run),
                data: serde_json::json!({
                    "job": watched.job,
                    "run": watched.run,
                    "session": watched.session,
                    "kind": komo_kernel::types::reply::ReplyKind::Card,
                    "from": crate::app::automation::watch::routine_from(watched),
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

/// 卡的正文（旧客户端与模型看到的那段）：每条一行标题与为什么。
fn card_text(suggestions: &[komo_kernel::types::suggestion::Suggestion]) -> String {
    let mut out = format!("主动看看提了 {} 条建议：", suggestions.len());
    for s in suggestions {
        out.push_str(&format!("\n- {}：{}", s.title, s.why));
    }
    out
}

/// 改主动看看的设置（写进 `bot.toml` 并热重载）。
pub(crate) async fn set(
    app: &Arc<App>,
    request: LookAroundSetRequest,
) -> OperationResult<CommandReply> {
    super::bot_messages::refuse_if_bot_turn(app, request.caller.as_ref(), "改主动看看的设置")
        .await?;
    let snapshot = app.snapshot();
    let profile = match request
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(wanted) => snapshot
            .agent
            .resolve_ref(wanted)
            .map_err(|err| match err {
                ResolveBotError::NotFound { .. } => OperationError::not_found(err.to_string()),
                _ => OperationError::invalid(err.to_string()),
            })?
            .clone(),
        None => snapshot.agent.default_profile().clone(),
    };
    let agent_id = profile.id.clone();

    let patch = LookAroundPatch {
        enabled: request.enabled,
        every: request.every,
        weekdays_only: request.weekdays_only,
        focus: request.focus,
    };
    super::bots::run_bot_edit(app, |_, snap| {
        let current = snap
            .agent
            .get(&agent_id)
            .ok_or_else(|| komo_config::EditError::NotFound(format!("bot `{agent_id}`")))?;
        let path = komo_config::bot_toml_path(&snap.start_only.data_dir, current);
        komo_config::edit_bot_toml_file(&path, |text| {
            komo_config::set_bot_look_around_text(text, &patch)
        })
    })
    .await?;

    let updated_profile = app
        .snapshot()
        .agent
        .get(&agent_id)
        .cloned()
        .unwrap_or(profile);
    let updated = updated_profile.look_around;
    let status = if updated.enabled {
        "已开启"
    } else {
        "已关闭"
    };
    let days = if updated.weekdays_only {
        "仅工作日"
    } else {
        "每天"
    };
    let focus = updated
        .focus
        .as_deref()
        .map(|f| format!(" · focus={f}"))
        .unwrap_or_default();
    let job_id = look_around_job_id(&agent_id).to_string();
    Ok(CommandReply {
        text: format!(
            "{} 的主动看看{status}（{}，{days}{focus}）",
            updated_profile.name,
            updated.every.as_str()
        ),
        handle: Some(job_id),
    })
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
    app: &App,
    request: SuggestionAddRequest,
) -> OperationResult<CommandReply> {
    let core = app.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    let session = core.session(request.caller.session.as_str()).await?;
    if !session.source.as_deref().is_some_and(is_look_around_source) {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "komo suggest add 只能在「主动看看」的 Run 里调用",
        ));
    }
    let live = Harness::live(&*core.storage, caller.conversation)
        .await
        .map_err(SessionError::from)?;
    if live.run.and_then(|run| run.inputs.first().copied()) != Some(caller.run) {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "调用方 Run 已结束：komo suggest add 只能在正在跑的「主动看看」Run 里调用",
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
        .unwrap_or_else(|| app.snapshot().agent.default_bot.clone());

    let outcome = app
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
            app.clock.now(),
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
    app: &App,
    agent: Option<&str>,
    all: bool,
) -> OperationResult<SuggestionListResponse> {
    let snapshot = app.snapshot();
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
    let suggestions = app
        .suggestions
        .list(agent.as_deref(), all)
        .await
        .map_err(OperationError::from)?;
    Ok(SuggestionListResponse { suggestions })
}

/// 采纳一条建议，并把请求语送进对应 bot 的主会话。
pub(crate) async fn accept_suggestion(
    app: &Arc<App>,
    id: &str,
) -> OperationResult<SuggestionActReply> {
    let existing = app
        .suggestions
        .get(id)
        .await
        .map_err(OperationError::from)?
        .ok_or_else(|| OperationError::not_found(format!("建议 {id}")))?;
    let suggestion = app
        .suggestions
        .decide(&existing.id, SuggestionStatus::Accepted, app.clock.now())
        .await
        .map_err(OperationError::from)?;

    let core = app.core()?;
    let (main, _) = core.main_session(&suggestion.agent).await?;
    crate::service::durable::background::watch::ensure(app, &main.id);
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
pub(crate) async fn dismiss_suggestion(app: &App, id: &str) -> OperationResult<SuggestionActReply> {
    let suggestion = app
        .suggestions
        .decide(id, SuggestionStatus::Dismissed, app.clock.now())
        .await
        .map_err(OperationError::from)?;
    Ok(SuggestionActReply {
        text: format!("已忽略 #{}，以后不再提类似建议", suggestion.handle),
        suggestion,
        session: None,
        run: None,
    })
}

//! bot 列表与设置（`docs/lean.md` §9.7：主页 = bot）。一个 bot 就是一个 Agent（`[agents.<id>]`），**没有新的存储**：
//! 列表读配置、各 bot 的主会话（没有就建）、介入与 `item ask` 的归属、automation 里最近的一次；设置读写 config.toml
//! 与 `{bot_dir}`（`SOUL.md`、`MEMORY.md`）。
//!
//! 归属规则：介入与提问落在哪个 bot 由发起它们的会话定（[`DurableCore::bot_of`]）；事项、重复 automation 属于操作者本人、
//! 不分 bot（`http::items` 开头），它们的触发会话记在默认 bot 名下，所以"下一次 automation"里重复的那类只算默认 bot。

use std::collections::HashMap;

use jiff::Timestamp;
use komo_kernel::protocol::http::{
    BotActivity, BotDetail, BotListResponse, BotRow, BotStatus, ErrorCode, InterventionListQuery,
    TaskListResponse, TaskSource, TaskState,
};
use komo_kernel::protocol::orchestrate::AutomationSummary;
use komo_kernel::types::agent::{AgentProfile, MemoryMode, SandboxMode};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::Harness;

use super::durable::DurableCore;
use super::durable::sessions::{SessionError, time_of};
use super::error::{OperationError, OperationResult};
use super::look_around::agent_of_look_around_job;
use super::state::GatewayState;

pub(crate) fn sandbox_word(mode: SandboxMode) -> &'static str {
    match mode {
        SandboxMode::Full => "full",
        SandboxMode::WorkspaceWrite => "workspace-write",
        SandboxMode::ReadOnly => "read-only",
    }
}

fn memory_word(mode: MemoryMode) -> &'static str {
    match mode {
        MemoryMode::Shared => "shared",
        MemoryMode::Private => "private",
        MemoryMode::Off => "off",
    }
}

fn status_of(needs_you: u32, asks: u32, running: bool) -> BotStatus {
    if needs_you > 0 {
        BotStatus::NeedsYou
    } else if asks > 0 {
        BotStatus::Asking
    } else if running {
        BotStatus::Running
    } else {
        BotStatus::Idle
    }
}

/// 一条 automation 归哪个 bot：一次性的看登记它的会话，主动看看与 Tidy-up 按 Agent，其余重复的（挂在事项上的）记在默认 bot 名下。
pub(crate) async fn automation_owner(
    core: &DurableCore,
    summary: &AutomationSummary,
    default: &str,
) -> String {
    if let Some(agent) = summary.id.strip_prefix("tidy-up:") {
        return agent.to_owned();
    }
    if let Some(agent) = agent_of_look_around_job(&summary.id) {
        return agent.to_owned();
    }
    if let Some(session) = &summary.session
        && let Ok(Some(record)) = core.storage.session(session.as_str()).await
    {
        return core
            .bot_of(&record, default)
            .await
            .unwrap_or_else(|_| default.to_owned());
    }
    default.to_owned()
}

/// 还排着的 automation，按 bot 分好（已触发、已取消、暂停、结束的不在里面）。
async fn automations_by_bot(
    state: &GatewayState,
    core: &DurableCore,
    default: &str,
) -> OperationResult<HashMap<String, Vec<AutomationSummary>>> {
    let mut out: HashMap<String, Vec<AutomationSummary>> = HashMap::new();
    for summary in crate::http::v2::automations::summaries(state, false)
        .await
        .map_err(|failure| OperationError(failure.error))?
    {
        if !matches!(summary.state.as_str(), "pending" | "active") {
            continue;
        }
        let bot = automation_owner(core, &summary, default).await;
        out.entry(bot).or_default().push(summary);
    }
    Ok(out)
}

/// 各 bot 下一次 automation 的时刻。
fn next_of(by_bot: &HashMap<String, Vec<AutomationSummary>>) -> HashMap<String, Timestamp> {
    by_bot
        .iter()
        .filter_map(|(bot, list)| {
            list.iter()
                .filter_map(|summary| summary.next)
                .min()
                .map(|at| (bot.clone(), at))
        })
        .collect()
}

/// 各 bot 名下未答的 `item ask` 条数：提问的会话归哪个 bot（读不出会话的算默认 bot）。
async fn asks_by_bot(
    state: &GatewayState,
    core: &DurableCore,
    default: &str,
) -> OperationResult<HashMap<String, u32>> {
    let items = state
        .items
        .list(None, false)
        .await
        .map_err(crate::service::item_ops::failure)?;
    let (_, asks) = super::items::statuses(state, &items).await?;
    let mut out: HashMap<String, u32> = HashMap::new();
    for ask in asks {
        let bot = bot_of_session(
            core,
            ask.question.session.as_ref().map(SessionId::as_str),
            default,
        )
        .await;
        *out.entry(bot).or_default() += 1;
    }
    Ok(out)
}

/// 一个 bot 的一行。`signals` 是整张表一次算好的归属与时刻。
struct Signals {
    needs_you: HashMap<String, u32>,
    asks: HashMap<String, u32>,
    next: HashMap<String, Timestamp>,
}

async fn row(
    core: &DurableCore,
    profile: &AgentProfile,
    default: &str,
    signals: &Signals,
) -> Result<BotRow, SessionError> {
    let (main, _) = core.main_session(&profile.id).await?;
    let live = Harness::live(&*core.storage, main.current_branch).await?;
    let needs_you = signals.needs_you.get(&profile.id).copied().unwrap_or(0);
    let asks = signals.asks.get(&profile.id).copied().unwrap_or(0);
    let running = live.run.is_some();
    Ok(BotRow {
        id: profile.id.clone(),
        name: profile.name.clone(),
        avatar: profile.avatar.clone(),
        default: profile.id == default,
        model: profile.model.clone(),
        effort: profile.effort.as_ref().map(|e| e.as_str().to_owned()),
        sandbox: sandbox_word(profile.sandbox).to_owned(),
        session: SessionId::from_raw(main.id.clone()),
        status: status_of(needs_you, asks, running),
        needs_you,
        asks,
        running,
        last_message: core.last_words(&main).await?,
        last_message_at: time_of(main.last_message_ms()),
        next_automation_at: signals.next.get(&profile.id).copied(),
    })
}

/// 需要用户的在前（介入、提问），其余按最近活动，再按名字与 id。
fn order(a: &BotRow, b: &BotRow) -> std::cmp::Ordering {
    let needs = |row: &BotRow| matches!(row.status, BotStatus::NeedsYou | BotStatus::Asking);
    needs(b)
        .cmp(&needs(a))
        .then(b.last_message_at.cmp(&a.last_message_at))
        .then(a.name.cmp(&b.name))
        .then(a.id.cmp(&b.id))
}

pub(crate) async fn list(state: &GatewayState) -> OperationResult<BotListResponse> {
    let core = state.core()?;
    let snapshot = state.snapshot();
    let default = snapshot.agent.default_bot.clone();
    let signals = Signals {
        needs_you: core.interventions_by_bot(&default).await?,
        asks: asks_by_bot(state, core, &default).await?,
        next: next_of(&automations_by_bot(state, core, &default).await?),
    };
    let mut bots = Vec::new();
    for profile in snapshot.agent.agents.values() {
        bots.push(row(core, profile, &default, &signals).await?);
    }
    bots.sort_by(order);
    let waiting_count = bots.iter().map(|bot| bot.needs_you + bot.asks).sum();
    Ok(BotListResponse {
        bots,
        waiting_count,
    })
}

/// 一个 bot 的一行（新建后回给网页，它直接跳进去）。
pub(crate) async fn one(state: &GatewayState, id: &str) -> OperationResult<BotRow> {
    let core = state.core()?;
    let snapshot = state.snapshot();
    let default = snapshot.agent.default_bot.clone();
    let profile = profile_of(state, id)?;
    let signals = Signals {
        needs_you: core.interventions_by_bot(&default).await?,
        asks: asks_by_bot(state, core, &default).await?,
        next: next_of(&automations_by_bot(state, core, &default).await?),
    };
    Ok(row(core, &profile, &default, &signals).await?)
}

pub(crate) fn profile_of(state: &GatewayState, id: &str) -> OperationResult<AgentProfile> {
    state
        .snapshot()
        .agent
        .get(id)
        .cloned()
        .ok_or_else(|| OperationError::not_found(format!("bot `{id}`")))
}

/// 删 bot 前的检查：存在、不是默认 bot、名下活着的会话都没有还在跑的工作。返回这些会话的 id，
/// 目录移走之后逐个逻辑删除。
pub(crate) async fn sessions_to_close(
    state: &GatewayState,
    id: &str,
) -> OperationResult<Vec<String>> {
    profile_of(state, id)?;
    if state.snapshot().agent.default_bot == id {
        return Err(OperationError::new(ErrorCode::Conflict, "默认 bot 不能删"));
    }
    let core = state.core()?;
    let sessions = core.live_sessions_of(id).await?;
    for session in &sessions {
        if !core.work_remaining(&session.id).await?.is_empty() {
            let title = session.title.as_deref().unwrap_or(&session.id);
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!("会话「{title}」还有在跑的工作，等它结束或先停掉再删"),
            ));
        }
    }
    Ok(sessions.into_iter().map(|session| session.id).collect())
}

pub(crate) async fn detail(state: &GatewayState, id: &str) -> OperationResult<BotDetail> {
    let core = state.core()?;
    let profile = profile_of(state, id)?;
    let default = state.snapshot().agent.default_bot.clone();
    let (main, _) = core.main_session(&profile.id).await?;
    Ok(BotDetail {
        id: profile.id.clone(),
        name: profile.name.clone(),
        avatar: profile.avatar.clone(),
        default: profile.id == default,
        session: SessionId::from_raw(main.id),
        model: profile.model.clone(),
        effort: profile.effort.as_ref().map(|e| e.as_str().to_owned()),
        sandbox: sandbox_word(profile.sandbox).to_owned(),
        memory: memory_word(profile.memory).to_owned(),
        tidy_up: profile.tidy_up,
        look_around_enabled: profile.look_around.enabled,
        look_around_every: profile.look_around.every,
        look_around_weekdays_only: profile.look_around.weekdays_only,
        look_around_focus: profile.look_around.focus.clone(),
        card: profile.peers.card.clone(),
        accept_bot_messages: profile.peers.accept,
        bot_messages_per_day: profile.peers.per_day,
    })
}

/// 一个 bot 的活动：它提的问题、停住的运行、派出的 worker、还排着的 automation。
pub(crate) async fn activity(state: &GatewayState, id: &str) -> OperationResult<BotActivity> {
    let core = state.core()?;
    profile_of(state, id)?;
    let default = state.snapshot().agent.default_bot.clone();

    // Needs you：提问的会话归这个 bot（读不出会话的算默认 bot）。
    let items = state
        .items
        .list(None, false)
        .await
        .map_err(crate::service::item_ops::failure)?;
    let (_, all_asks) = super::items::statuses(state, &items).await?;
    let mut asks = Vec::new();
    for ask in all_asks {
        if bot_of_session(
            core,
            ask.question.session.as_ref().map(SessionId::as_str),
            &default,
        )
        .await
            == id
        {
            asks.push(ask);
        }
    }

    let mut interventions = Vec::new();
    for summary in core
        .interventions(&InterventionListQuery::default())
        .await?
    {
        if bot_of_session(core, Some(summary.session.as_str()), &default).await == id {
            interventions.push(summary);
        }
    }

    let mut workers = Vec::new();
    for task in core
        .task_page_for_goal(false, None, Some(WORKER_SCAN), None)
        .await?
        .tasks
    {
        if task.source != TaskSource::Dispatched {
            continue;
        }
        if bot_of_session(core, Some(task.session.as_str()), &default).await == id {
            workers.push(task);
        }
    }
    // 在跑的在前，其余保持最近的在前；面板里不放太长。
    workers.sort_by_key(|task| task.state != komo_kernel::protocol::http::TaskState::Running);
    workers.truncate(WORKERS_SHOWN);
    // 侧栏 worker 行的预览：留下的这几个才去读最后一句（读不出就缺省，不让整个面板失败）。
    for task in &mut workers {
        if let Ok(Some(record)) = core.storage.session(task.session.as_str()).await {
            task.last_message = core
                .last_words(&record)
                .await
                .ok()
                .filter(|words| !words.is_empty());
        }
    }

    let mut automations = automations_by_bot(state, core, &default)
        .await?
        .remove(id)
        .unwrap_or_default();
    automations.sort_by_key(|summary| summary.next);
    let archived = core
        .archived_count_of(id, &default, usize::MAX, ARCHIVED_SHOWN)
        .await?;
    Ok(BotActivity {
        asks,
        interventions,
        workers,
        automations,
        archived: Some(archived),
    })
}

/// 往回看多少个任务会话找这个 bot 的 worker、面板里最多放几个。
/// 这个 bot 名下已归档的 worker（`TaskState::Archived`，删除了的不列），最近的在前，最多
/// [`ARCHIVED_SHOWN`] 个；每行带最后一句（读不出就缺省）。
pub(crate) async fn archived_workers(
    state: &GatewayState,
    id: &str,
) -> OperationResult<TaskListResponse> {
    let core = state.core()?;
    profile_of(state, id)?;
    let default = state.snapshot().agent.default_bot.clone();
    let mut tasks = Vec::new();
    for task in core.task_page_for_goal(true, None, None, None).await?.tasks {
        if task.source != TaskSource::Dispatched || task.state != TaskState::Archived {
            continue;
        }
        if bot_of_session(core, Some(task.session.as_str()), &default).await == id {
            tasks.push(task);
            if tasks.len() >= ARCHIVED_SHOWN {
                break;
            }
        }
    }
    for task in &mut tasks {
        if let Ok(Some(record)) = core.storage.session(task.session.as_str()).await {
            task.last_message = core
                .last_words(&record)
                .await
                .ok()
                .filter(|words| !words.is_empty());
        }
    }
    Ok(TaskListResponse {
        tasks,
        next_cursor: None,
    })
}

const ARCHIVED_SHOWN: usize = 50;
const WORKER_SCAN: usize = 60;
const WORKERS_SHOWN: usize = 12;

/// 一个会话归哪个 bot；没有会话或读不出来的算默认 bot。
pub(crate) async fn bot_of_session(
    core: &DurableCore,
    session: Option<&str>,
    default: &str,
) -> String {
    let Some(session) = session else {
        return default.to_owned();
    };
    match core.storage.session(session).await {
        Ok(Some(record)) => core
            .bot_of(&record, default)
            .await
            .unwrap_or_else(|_| default.to_owned()),
        _ => default.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(id: &str, status: BotStatus, at: i64) -> BotRow {
        BotRow {
            id: id.into(),
            name: id.into(),
            avatar: None,
            default: false,
            model: "main".into(),
            effort: None,
            sandbox: "full".into(),
            session: SessionId::from_raw(format!("s-{id}")),
            status,
            needs_you: 0,
            asks: 0,
            running: false,
            last_message: String::new(),
            last_message_at: time_of(at),
            next_automation_at: None,
        }
    }

    #[test]
    fn status_reads_needs_you_before_asking_before_running() {
        assert_eq!(status_of(1, 1, true), BotStatus::NeedsYou);
        assert_eq!(status_of(0, 2, true), BotStatus::Asking);
        assert_eq!(status_of(0, 0, true), BotStatus::Running);
        assert_eq!(status_of(0, 0, false), BotStatus::Idle);
    }

    #[test]
    fn the_ones_that_need_you_come_first_then_the_most_recent() {
        let mut bots = vec![
            bot("quiet-new", BotStatus::Idle, 3_000),
            bot("asking-old", BotStatus::Asking, 1_000),
            bot("busy", BotStatus::Running, 2_000),
            bot("stuck-older", BotStatus::NeedsYou, 500),
        ];
        bots.sort_by(order);
        let names: Vec<&str> = bots.iter().map(|bot| bot.id.as_str()).collect();
        assert_eq!(names, ["asking-old", "stuck-older", "quiet-new", "busy"]);
    }
}

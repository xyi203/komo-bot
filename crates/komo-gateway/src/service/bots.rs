//! bot 列表与设置（`docs/lean.md` §9.7：主页 = bot）。一个 bot 就是一个 Agent（`[agents.<id>]`），**没有新的存储**：
//! 列表读配置、各 bot 的主会话（没有就建）、介入与 `item ask` 的归属、automation 里最近的一次；设置读写 config.toml
//! 与 `{bot_dir}`（`SOUL.md`、`MEMORY.md`）。
//!
//! 归属规则：介入与提问落在哪个 bot 由发起它们的会话定（[`DurableCore::bot_of`]）；事项、重复 automation 属于操作者本人、
//! 不分 bot（`http::items` 开头），它们的触发会话记在默认 bot 名下，所以"下一次 automation"里重复的那类只算默认 bot。

use std::collections::HashMap;

use jiff::Timestamp;
use komo_kernel::cron::JobStatus;
use komo_kernel::protocol::http::{BotDetail, BotListResponse, BotRow, BotStatus};
use komo_kernel::types::agent::{AgentProfile, MemoryMode, SandboxMode};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::Harness;
use komo_runtime::durable::harness::orchestration::automation;

use super::durable::sessions::{SessionError, time_of};
use super::durable::{DurableCore, background::tidy_up};
use super::error::{OperationError, OperationResult};
use super::look_around::agent_of_look_around_job;
use super::state::GatewayState;

/// 用途一行最多多少字（按字符，超出补 `…`）。
const PURPOSE_CHARS: usize = 80;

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

/// `instructions` 的第一行有字的那行，截断成一句。
fn purpose_line(profile: &AgentProfile) -> String {
    let first = profile
        .instructions
        .as_deref()
        .and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or_default();
    if first.chars().count() <= PURPOSE_CHARS {
        return first.to_owned();
    }
    let mut cut: String = first.chars().take(PURPOSE_CHARS).collect();
    cut.push('…');
    cut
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

/// 各 bot 下一次 automation 的时刻：一次性的（按登记它的会话归属）、主动看看（按 Agent）、Tidy-up（按 Agent）、
/// 其余重复的（记在默认 bot 名下）。已暂停、已结束的不算。
async fn next_automations(
    state: &GatewayState,
    core: &DurableCore,
    default: &str,
) -> Result<HashMap<String, Timestamp>, SessionError> {
    let mut next: HashMap<String, Timestamp> = HashMap::new();
    let mut note = |bot: &str, at: Timestamp| {
        let slot = next.entry(bot.to_owned()).or_insert(at);
        if at < *slot {
            *slot = at;
        }
    };
    for record in automation::list(&*core.storage).await? {
        if !record.is_pending() {
            continue;
        }
        let session = core
            .storage
            .conversation(record.conversation)
            .await?
            .and_then(|conversation| conversation.session);
        let bot = match session {
            Some(id) => match core.storage.session(&id).await? {
                Some(record) => core.bot_of(&record, default).await?,
                None => default.to_owned(),
            },
            None => default.to_owned(),
        };
        note(&bot, time_of(record.due));
    }
    let jobs = state
        .cron
        .list()
        .await
        .map_err(|error| SessionError::Internal(error.to_string()))?;
    for job in jobs {
        if job.status != JobStatus::Active {
            continue;
        }
        let Some(at) = job.next_run_at else { continue };
        let bot = agent_of_look_around_job(job.id.as_str()).unwrap_or(default);
        note(bot, at);
    }
    for listed in tidy_up::listed(state) {
        if let Some(ms) = listed.next_ms
            && let Ok(at) = Timestamp::from_millisecond(ms)
        {
            note(&listed.agent, at);
        }
    }
    Ok(next)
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
        let bot = match &ask.question.session {
            Some(session) => match core.storage.session(session.as_str()).await {
                Ok(Some(record)) => core
                    .bot_of(&record, default)
                    .await
                    .unwrap_or_else(|_| default.to_owned()),
                _ => default.to_owned(),
            },
            None => default.to_owned(),
        };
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
        default: profile.id == default,
        purpose: purpose_line(profile),
        model: profile.model.clone(),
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

/// 需要主人的在前（介入、提问），其余按最近活动，再按名字。
fn order(a: &BotRow, b: &BotRow) -> std::cmp::Ordering {
    let needs = |row: &BotRow| matches!(row.status, BotStatus::NeedsYou | BotStatus::Asking);
    needs(b)
        .cmp(&needs(a))
        .then(b.last_message_at.cmp(&a.last_message_at))
        .then(a.id.cmp(&b.id))
}

pub(crate) async fn list(state: &GatewayState) -> OperationResult<BotListResponse> {
    let core = state.core()?;
    let snapshot = state.snapshot();
    let default = snapshot.agent.default_agent.clone();
    let signals = Signals {
        needs_you: core.interventions_by_bot(&default).await?,
        asks: asks_by_bot(state, core, &default).await?,
        next: next_automations(state, core, &default).await?,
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
    let default = snapshot.agent.default_agent.clone();
    let profile = profile_of(state, id)?;
    let signals = Signals {
        needs_you: core.interventions_by_bot(&default).await?,
        asks: asks_by_bot(state, core, &default).await?,
        next: next_automations(state, core, &default).await?,
    };
    Ok(row(core, &profile, &default, &signals).await?)
}

pub(crate) fn profile_of(state: &GatewayState, id: &str) -> OperationResult<AgentProfile> {
    state
        .snapshot()
        .agent
        .get(id)
        .cloned()
        .ok_or_else(|| OperationError::not_found(format!("bot `{id}`（[agents.{id}]）")))
}

pub(crate) async fn detail(state: &GatewayState, id: &str) -> OperationResult<BotDetail> {
    let core = state.core()?;
    let profile = profile_of(state, id)?;
    let default = state.snapshot().agent.default_agent.clone();
    let (main, _) = core.main_session(&profile.id).await?;
    Ok(BotDetail {
        id: profile.id.clone(),
        default: profile.id == default,
        session: SessionId::from_raw(main.id),
        purpose: profile.instructions.clone(),
        model: profile.model.clone(),
        sandbox: sandbox_word(profile.sandbox).to_owned(),
        memory: memory_word(profile.memory).to_owned(),
        tidy_up: profile.tidy_up,
        look_around_enabled: profile.look_around.enabled,
        look_around_every: profile.look_around.every,
        look_around_weekdays_only: profile.look_around.weekdays_only,
        look_around_focus: profile.look_around.focus.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(id: &str, status: BotStatus, at: i64) -> BotRow {
        BotRow {
            id: id.into(),
            default: false,
            purpose: String::new(),
            model: None,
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

    #[test]
    fn the_purpose_is_the_first_line_with_words_cut_to_a_sentence() {
        let mut profile = AgentProfile::new("ledger");
        assert_eq!(purpose_line(&profile), "");
        profile.instructions = Some("\n  管账  \n第二行".into());
        assert_eq!(purpose_line(&profile), "管账");
        profile.instructions = Some("字".repeat(200));
        let line = purpose_line(&profile);
        assert_eq!(line.chars().count(), PURPOSE_CHARS + 1);
        assert!(line.ends_with('…'));
    }
}

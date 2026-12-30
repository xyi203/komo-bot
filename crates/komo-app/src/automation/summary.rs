//! automation 的清单行（`AutomationSummary`）：一次性唤醒（durable 登记）、重复定时（cron 表）、内置的
//! Tidy-up。HTTP（`/v1/automations`、Item 详情）与 bot 活动面板共用，业务层不反过来调 HTTP 层。

use komo_kernel::cron::{CronJob, JobStatus, Trigger};
use komo_kernel::protocol::http::AutomationSummary;
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::orchestration::automation::{
    self, AutomationRecord, AutomationState,
};

use super::Automations;
use super::tidy_up;
use crate::chat::SessionError;
use crate::chat::sessions::time_of;
use crate::durable::DurableCore;
use crate::error::OperationResult;

fn schedule_text(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Cron { expr, tz } => format!("{expr} {tz}"),
        Trigger::At { at } => format!("@at {at}"),
    }
}

pub(crate) fn cron_summary(job: &CronJob) -> AutomationSummary {
    AutomationSummary {
        id: job.id.to_string(),
        kind: "every".into(),
        title: job.name.clone(),
        schedule: schedule_text(&job.trigger),
        next: job.next_run_at.filter(|_| job.status == JobStatus::Active),
        state: job.status.as_str().to_owned(),
        item: job.item.as_ref().map(ToString::to_string),
        session: None,
        builtin: crate::builtin_jobs::is_builtin_job(job.id.as_str()),
        bot: None,
    }
}

pub(crate) async fn wake_summary(
    automations: &Automations,
    record: &AutomationRecord,
) -> OperationResult<AutomationSummary> {
    let core = automations.base.core()?;
    let session = core
        .storage
        .conversation(record.conversation)
        .await
        .map_err(SessionError::from)?
        .and_then(|conversation| conversation.session)
        .map(SessionId::from_raw);
    let (state_name, next) = match record.state {
        AutomationState::Pending => ("pending", Some(time_of(record.due))),
        AutomationState::Fired { .. } => ("fired", None),
        AutomationState::Cancelled { .. } => ("cancelled", None),
    };
    let title = record
        .title
        .clone()
        .or_else(|| {
            record
                .note
                .lines()
                .next()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "一次性唤醒".into());
    Ok(AutomationSummary {
        id: record.handle(),
        kind: "once".into(),
        title,
        schedule: time_of(record.due).to_string(),
        next,
        state: state_name.into(),
        item: record.item.clone(),
        session,
        builtin: false,
        bot: None,
    })
}

/// 全部 automation 的清单行：一次性的、重复的、内置的（Tidy-up），每行带上归属的 bot（[`owner`]）。
/// `all` 带上已触发、已取消、已结束的。HTTP 的 `GET /v1/automations` 与 bot 活动面板（[`super::bots`]）共用。
pub(crate) async fn summaries(
    automations: &Automations,
    all: bool,
) -> OperationResult<Vec<AutomationSummary>> {
    let core = automations.base.core()?;
    let mut summaries = Vec::new();
    for record in automation::list(&*core.storage)
        .await
        .map_err(SessionError::from)?
    {
        if all || record.is_pending() {
            summaries.push(wake_summary(automations, &record).await?);
        }
    }
    for job in automations.base.cron.list().await? {
        if all || job.status != JobStatus::Done {
            let mut summary = cron_summary(&job);
            // 条件等待（`--once`）叫醒的是登记它的会话：按那段会话认 bot，同一次性唤醒。
            if let Some(conversation) = job.wake {
                summary.session = core
                    .storage
                    .conversation(conversation)
                    .await
                    .map_err(SessionError::from)?
                    .and_then(|conversation| conversation.session)
                    .map(SessionId::from_raw);
            }
            summaries.push(summary);
        }
    }
    summaries.extend(tidy_up::listed(automations).into_iter().map(tidy_summary));
    let default = automations.base.snapshot().agent.default_bot.clone();
    for summary in &mut summaries {
        summary.bot = Some(owner(core, summary, &default).await);
    }
    Ok(summaries)
}

/// 一条 automation 归哪个 bot：Tidy-up 与主动看看按 id 里的 Agent；有登记会话的（一次性唤醒、条件等待）看那段
/// 会话；其余重复的记在默认 bot 名下（它们触发出来的会话也归默认 bot，见 `cron::new_session`）。
/// 这是归属的唯一回答处：清单行的 `bot` 与 bot 活动面板都用它。
pub(crate) async fn owner(
    core: &DurableCore,
    summary: &AutomationSummary,
    default: &str,
) -> String {
    if let Some(agent) = summary.id.strip_prefix("tidy-up:") {
        return agent.to_owned();
    }
    if let Some(agent) = crate::builtin_jobs::agent_of_look_around_job(&summary.id) {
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

pub(crate) fn tidy_summary(listed: tidy_up::Listed) -> AutomationSummary {
    AutomationSummary {
        id: format!("tidy-up:{}", listed.agent),
        kind: "built-in".into(),
        title: format!("整理 MEMORY.md（{}）", listed.name),
        schedule: "每天一次，Agent 空闲时".into(),
        next: listed
            .next_ms
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()),
        state: "active".into(),
        item: None,
        session: None,
        builtin: true,
        bot: Some(listed.agent.clone()),
    }
}

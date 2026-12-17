//! automation 的清单行（`AutomationSummary`）：一次性唤醒（durable 登记）、重复定时（cron 表）、内置的
//! Tidy-up。HTTP（`/v1/automations`、Item 详情）与 bot 活动面板共用，业务层不反过来调 HTTP 层。

use komo_kernel::cron::{CronJob, Trigger};
use komo_kernel::protocol::http::AutomationSummary;
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::orchestration::automation::{
    self, AutomationRecord, AutomationState,
};

use super::durable::SessionError;
use super::durable::background::tidy_up;
use super::durable::sessions::time_of;
use super::error::OperationResult;
use super::state::GatewayState;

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
        next: job.next_run_at,
        state: job.status.as_str().to_owned(),
        item: job.item.as_ref().map(ToString::to_string),
        session: None,
        builtin: super::look_around::is_builtin_job(job.id.as_str()),
    }
}

pub(crate) async fn wake_summary(
    state: &GatewayState,
    record: &AutomationRecord,
) -> OperationResult<AutomationSummary> {
    let core = state.core()?;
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
    })
}

/// 全部 automation 的清单行：一次性的、重复的、内置的（Tidy-up）。`all` 带上已触发、已取消、已结束的。
/// HTTP 的 `GET /v1/automations` 与 bot 活动面板（[`super::bots`]）共用。
pub(crate) async fn summaries(
    state: &GatewayState,
    all: bool,
) -> OperationResult<Vec<AutomationSummary>> {
    let core = state.core()?;
    let mut automations = Vec::new();
    for record in automation::list(&*core.storage)
        .await
        .map_err(SessionError::from)?
    {
        if all || record.is_pending() {
            automations.push(wake_summary(state, &record).await?);
        }
    }
    for job in state.cron.list().await? {
        if all || job.status != komo_kernel::cron::JobStatus::Done {
            automations.push(cron_summary(&job));
        }
    }
    automations.extend(tidy_up::listed(state).into_iter().map(tidy_summary));
    Ok(automations)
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
    }
}

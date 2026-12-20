//! 后台作业（`komo bg`，`docs/slim.md` §5）的清单行：把 `komo.monitors` 的登记翻成协议类型、补上挂它的会话。
//! HTTP（`/v1/bg`）与 Activity 的 worker 详情共用。

use std::collections::{HashMap, hash_map::Entry};

use komo_kernel::durable::{ConversationId, SessionKind};
use komo_kernel::protocol::http::JobSummary;
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::orchestration::jobs::{self, JobState};

use crate::service::durable::DurableCore;
use crate::service::durable::sessions::{SessionError, kind_name, time_of};

/// 清单里脚本最多留几个字。
const COMMAND_CHARS: usize = 120;

/// 后台作业清单（`GET /v1/bg`、`komo bg list`）：还在跑的在前（按开始时刻），`all` 时已结束的接在后面。
pub(crate) async fn summaries(
    core: &DurableCore,
    all: bool,
) -> Result<Vec<JobSummary>, SessionError> {
    let records = jobs::list(&*core.storage)
        .await
        .map_err(SessionError::from)?;
    summaries_from(core, records, all).await
}

async fn source(
    core: &DurableCore,
    conversation: ConversationId,
) -> Result<(Option<SessionId>, Option<String>), SessionError> {
    let Some(id) = core
        .storage
        .conversation(conversation)
        .await?
        .and_then(|c| c.session)
    else {
        return Ok((None, None));
    };
    let kind = core
        .storage
        .session(&id)
        .await?
        .map(|record| match record.kind {
            SessionKind::Cron => "cron".to_owned(),
            kind => kind_name(kind).to_owned(),
        });
    Ok((Some(SessionId::from_raw(id)), kind))
}

pub(crate) async fn summaries_from(
    core: &DurableCore,
    mut records: Vec<jobs::BackgroundJob>,
    all: bool,
) -> Result<Vec<JobSummary>, SessionError> {
    records.retain(|record| all || record.is_live());
    records.sort_by_key(|record| (!record.is_live(), record.started_at));
    let mut out = Vec::with_capacity(records.len());
    let mut sources = HashMap::new();
    for record in records {
        let (session, session_kind) = match sources.entry(record.conversation) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(source(core, record.conversation).await?),
        }
        .clone();
        let (state, reason, detail, ended_at) = match &record.state {
            JobState::Starting => ("starting", None, None, None),
            JobState::Running => ("running", None, None, None),
            JobState::Ended {
                reason, detail, at, ..
            } => (
                "ended",
                Some(reason.clone()),
                detail.clone(),
                Some(time_of(*at)),
            ),
        };
        let (exit_code, output, delivered) = match &record.state {
            JobState::Ended {
                code,
                output,
                delivered,
                ..
            } => (*code, output.clone(), *delivered),
            _ => (None, None, None),
        };
        let mut command: String = record.command.chars().take(COMMAND_CHARS).collect();
        if record.command.chars().count() > COMMAND_CHARS {
            command.push('…');
        }
        out.push(JobSummary {
            handle: record.handle(),
            title: record.title.clone(),
            session,
            session_kind,
            state: state.to_owned(),
            reason,
            detail,
            started_at: time_of(record.started_at),
            ended_at,
            command,
            script: record.script,
            exit_code,
            output,
            delivered,
        });
    }
    Ok(out)
}

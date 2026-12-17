//! 后台工作进对话（`docs/redesign-product.md` §4.2、§5）：每轮的回执（派出 worker、建定时）与
//! 运行记录（看不见的后台会话）。

use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::background::{
    RunReceipt, RunReceiptKind, RunReceiptsResponse, RunRecord, RunRecordsQuery, RunRecordsResponse,
};
use komo_kernel::protocol::http::CallerIdentity;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_store::{NewRunReceipt, TursoRunReceiptRepo};

use super::durable::background::hidden_runs;
use super::durable::sessions::{SessionError, state_of, time_of};
use super::look_around::LOOK_AROUND_JOB_PREFIX;
use super::state::GatewayState;

const DEFAULT_RECORDS: u32 = 50;
const MAX_RECORDS: u32 = 500;

fn repo(state: &GatewayState) -> TursoRunReceiptRepo {
    TursoRunReceiptRepo::new(state.db.clone())
}

/// 在 Run 里做成了一件要出回执的事：记一行（终端里没有调用方就不记）。记不上只写日志——命令本身已经成了。
pub(crate) async fn remember(
    state: &GatewayState,
    caller: Option<&CallerIdentity>,
    request_key: &str,
    kind: RunReceiptKind,
    target: &str,
    title: &str,
    detail: &str,
) {
    let Some(caller) = caller else { return };
    let kind = match kind {
        RunReceiptKind::Worker => "worker",
        RunReceiptKind::Automation => "automation",
    };
    let receipt = NewRunReceipt {
        request_key: request_key.to_owned(),
        session: caller.session.as_str().to_owned(),
        run: caller.run.as_str().to_owned(),
        kind: kind.to_owned(),
        target: target.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
    };
    if let Err(error) = repo(state).add(receipt, state.clock.now()).await {
        tracing::warn!(%error, kind, "回执没记上");
    }
}

/// `GET /v1/sessions/{id}/receipts`。
pub(crate) async fn receipts(
    state: &GatewayState,
    session: &str,
) -> Result<RunReceiptsResponse, SessionError> {
    let rows = repo(state)
        .of_session(session)
        .await
        .map_err(|error| SessionError::Internal(error.to_string()))?;
    // 派出的 worker：按短号对上任务清单里这段对话派出的那条，交回后前端把回执行画成交回卡。
    let tasks = if rows.iter().any(|row| row.kind == "worker") {
        let core = state
            .core()
            .map_err(|error| SessionError::Internal(error.to_string()))?;
        let (workers, _) = core.worker_tasks(true, None).await?;
        workers
            .into_iter()
            .filter(|task| {
                task.dispatched_by
                    .as_ref()
                    .is_some_and(|by| by.as_str() == session)
            })
            .collect()
    } else {
        Vec::new()
    };
    let receipts = rows
        .into_iter()
        .filter_map(|row| {
            let kind = match row.kind.as_str() {
                "worker" => RunReceiptKind::Worker,
                "automation" => RunReceiptKind::Automation,
                _ => return None,
            };
            let task = (kind == RunReceiptKind::Worker)
                .then(|| tasks.iter().find(|task| task.handle == row.target).cloned())
                .flatten();
            Some(RunReceipt {
                task,
                run: RunId::from_raw(row.run),
                kind,
                target: row.target,
                title: row.title,
                detail: row.detail,
                created_at: komo_store::db::from_ts(row.created_at),
            })
        })
        .collect();
    Ok(RunReceiptsResponse { receipts })
}

/// 运行记录里这一行是哪种。
fn kind_of(source: Option<&str>, title: Option<&str>) -> (&'static str, Option<String>) {
    let routine = source.and_then(|source| source.strip_prefix("cron:"));
    if routine.is_some_and(|job| job.starts_with(LOOK_AROUND_JOB_PREFIX))
        || title == Some("主动看看")
    {
        return ("look_around", routine.map(str::to_owned));
    }
    if title == Some("watchdog") {
        return ("watchdog", routine.map(str::to_owned));
    }
    match routine {
        Some(job) => ("routine", Some(job.to_owned())),
        None => ("other", None),
    }
}

/// `GET /v1/run-records`：看不见的后台会话，最新的在前。
pub(crate) async fn run_records(
    state: &GatewayState,
    query: RunRecordsQuery,
) -> Result<RunRecordsResponse, SessionError> {
    let core = state
        .core()
        .map_err(|error| SessionError::Internal(error.to_string()))?;
    let days = state.snapshot().execution.hidden_run_retention_days;
    let limit = query.limit.unwrap_or(DEFAULT_RECORDS).clamp(1, MAX_RECORDS) as usize;
    let mut records: Vec<_> = core
        .list_sessions(false)
        .await?
        .into_iter()
        .filter(|record| record.hidden && record.kind != SessionKind::Main)
        .filter(|record| {
            query
                .agent
                .as_deref()
                .is_none_or(|agent| record.agent.as_deref() == Some(agent))
        })
        .collect();
    records.sort_by_key(|record| std::cmp::Reverse(record.created_at));
    records.truncate(limit);
    let mut runs = Vec::with_capacity(records.len());
    for record in records {
        let running = !core.unfinished_runs(&record.id).await?.is_empty();
        let (kind, routine) = kind_of(record.source.as_deref(), record.title.as_deref());
        runs.push(RunRecord {
            session: SessionId::from_raw(record.id.clone()),
            title: record.title.clone().unwrap_or_default(),
            agent: record.agent.clone(),
            kind: kind.to_owned(),
            routine,
            state: state_of(record.lifecycle),
            running,
            created_at: time_of(record.created_at),
            delete_after: hidden_runs::delete_after(&record, days).map(time_of),
        });
    }
    Ok(RunRecordsResponse {
        runs,
        retention_days: days,
    })
}

#[cfg(test)]
mod tests {
    use super::kind_of;

    #[test]
    fn run_records_are_classified_by_source_then_title() {
        assert_eq!(
            kind_of(Some("cron:look-around:a"), Some("x")).0,
            "look_around"
        );
        assert_eq!(kind_of(Some("cron:j1"), Some("watchdog")).0, "watchdog");
        assert_eq!(
            kind_of(Some("cron:j2"), Some("开热水器")),
            ("routine", Some("j2".to_owned()))
        );
        assert_eq!(kind_of(Some("web"), Some("主动看看")).0, "look_around");
        assert_eq!(kind_of(None, None).0, "other");
    }
}

//! `GET /v1/monitors`：监听清单（`komo monitor list`，roadmap-muse S4）。登记在 `durable.db` 的
//! `komo.monitors`（`docs/monitor.md`），这里只把它翻成协议类型、补上挂它的会话。
//!
//! `POST /v1/monitors/{handle}/stop`：操作者停一个监听（`komo monitor stop`）。与模型的 `monitor_stop`
//! 同一套登记（`ended{stopped}`），结束消息照常交回挂它的会话。

use std::collections::{HashMap, hash_map::Entry};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::durable::{ConversationId, SessionKind};
use komo_kernel::protocol::http::{
    CommandReply, MonitorListQuery, MonitorListResponse, MonitorStartRequest, MonitorSummary,
    MonitorWaitRequest,
};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::orchestration::monitor::{self, MonitorState};
use komo_tools::tools::detach::DetachedWait;

use crate::http::Api;
use crate::http::error::ApiResult;
use crate::service::durable::DurableCore;
use crate::service::durable::sessions::{SessionError, kind_name, time_of};

/// 清单里脚本最多留几个字。
const COMMAND_CHARS: usize = 120;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/monitors", get(list).post(start))
        .route("/v1/monitors/{handle}/stop", post(stop))
        .route("/v1/monitors/{handle}/wait", post(wait))
}

/// 对话会话里 `komo monitor wait` 最多等几秒：同 `bash` 拒绝 10 秒以上 sleep 的限制，对话里不长时间阻塞。
const CONVERSATION_WAIT_SECS: u64 = 9;
/// worker 会话里最多等几秒（不超过 worker 脚本默认的让出时间）。
const WORKER_WAIT_SECS: u64 = 600;

/// `POST /v1/monitors/{handle}/wait`：等转后台的命令或脚本结束（`komo monitor wait`）。结束了就把
/// 交回正文当场答回去，之后不再作为消息交回；到时还在跑就说还在跑，结束时照常交回。
async fn wait(
    State(api): State<Api>,
    Path(handle): Path<String>,
    Json(request): Json<MonitorWaitRequest>,
) -> ApiResult<Json<CommandReply>> {
    let core = api.state.core()?;
    let records = monitor::list(&*core.storage)
        .await
        .map_err(SessionError::from)?;
    let found: Vec<_> = parse_handle(&handle)
        .into_iter()
        .filter_map(|id| records.iter().find(|record| record.id == id))
        .collect();
    let [record] = found.as_slice() else {
        return Err(
            SessionError::NotFound(format!("监听 #{}", handle.trim_start_matches('#'))).into(),
        );
    };
    let short = short_handle(record.id);
    let snapshot = api.state.snapshot();
    let conversation = match crate::service::durable::hooks::resolve(
        &api.state,
        &*core.storage,
        record.conversation,
        &snapshot,
    )
    .await
    {
        Ok(resolved) => resolved.is_conversation(),
        Err(_) => true,
    };
    let cap = if conversation {
        CONVERSATION_WAIT_SECS
    } else {
        WORKER_WAIT_SECS
    };
    let asked = request.timeout_secs.unwrap_or(cap);
    let secs = asked.min(cap);
    let capped = (asked > cap)
        .then(|| format!("（对话会话里最多等 {cap} 秒）"))
        .unwrap_or_default();
    // 普通监听的结束通知不能被 wait 拿走：只认转后台的命令与脚本。
    let outcome = match core.harness.deps().orchestration.detacher() {
        Some(detacher) if record.is_detached() => {
            detacher.wait(record.id, Duration::from_secs(secs)).await
        }
        _ => DetachedWait::Gone,
    };
    let text = match outcome {
        DetachedWait::Done {
            text,
            earlier: false,
        } => format!("{text}\n\n（结果已在这里交回，不会再作为消息交回）"),
        DetachedWait::Done {
            text,
            earlier: true,
        } => {
            format!("{text}\n\n（等之前它就已经结束，这份结果当时也已作为消息交回）")
        }
        DetachedWait::Running => format!(
            "#{short} 等了 {secs} 秒还在跑{capped}；结束时结果照常作为消息交回。不用反复等，接着做别的或结束这一轮。"
        ),
        DetachedWait::Gone => match &record.state {
            MonitorState::Ended { reason, .. } => {
                format!("#{short} 已经结束（{reason}），结果当时已交回；这里没留正文。")
            }
            _ => format!(
                "#{short} 不是转到后台的命令或脚本，等不了；要停用 komo monitor stop {short}。"
            ),
        },
    };
    Ok(Json(CommandReply {
        text,
        handle: Some(short),
    }))
}

/// `POST /v1/monitors`：Run 里的命令行挂一个监听（`komo monitor start`）。
async fn start(
    State(api): State<Api>,
    Json(request): Json<MonitorStartRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        super::orchestrate::monitor_start(&api.state, request).await?,
    ))
}

/// 停一个监听（短号，带不带 `#` 都行）。已结束的再停是空操作，照样答它现在的样子。
async fn stop(
    State(api): State<Api>,
    Path(handle): Path<String>,
) -> ApiResult<Json<MonitorSummary>> {
    let core = api.state.core()?;
    let records = monitor::list(&*core.storage)
        .await
        .map_err(SessionError::from)?;
    let mut found: Vec<_> = parse_handle(&handle)
        .into_iter()
        .filter(|id| records.iter().any(|record| record.id == *id))
        .collect();
    if found.len() != 1 {
        return Err(
            SessionError::NotFound(format!("监听 #{}", handle.trim_start_matches('#'))).into(),
        );
    }
    let id = found.remove(0);
    core.stop_monitor(id, "操作者停下").await?;
    let wanted = short_handle(id);
    summaries(core, true)
        .await?
        .into_iter()
        .find(|summary| summary.handle == wanted)
        .map(Json)
        .ok_or_else(|| SessionError::NotFound(format!("监听 #{wanted}")).into())
}

/// 还在跑的在前（按开始时刻），`all` 时已结束的接在后面。
async fn list(
    State(api): State<Api>,
    Query(query): Query<MonitorListQuery>,
) -> ApiResult<Json<MonitorListResponse>> {
    let core = api.state.core()?;
    Ok(Json(MonitorListResponse {
        monitors: summaries(core, query.all).await?,
    }))
}

/// 线上的 `delivery` 词（与 `MonitorDelivery` 的 serde 一致）。
fn delivery_word(delivery: monitor::MonitorDelivery) -> &'static str {
    use monitor::MonitorDelivery;
    match delivery {
        MonitorDelivery::Events => "events",
        MonitorDelivery::Exit => "exit",
        MonitorDelivery::Failure => "failure",
        MonitorDelivery::Silent => "silent",
    }
}

/// 监听清单（见 [`list`]）；目标详情（`matters::overview`）也用它。
pub(crate) async fn summaries(
    core: &DurableCore,
    all: bool,
) -> Result<Vec<MonitorSummary>, SessionError> {
    let records = monitor::list(&*core.storage)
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
    mut records: Vec<monitor::MonitorRecord>,
    all: bool,
) -> Result<Vec<MonitorSummary>, SessionError> {
    records.retain(|record| all || record.is_live());
    records.sort_by_key(|record| (!record.is_live(), record.started_at));
    let mut monitors = Vec::with_capacity(records.len());
    let mut sources = HashMap::new();
    for record in records {
        let (session, session_kind) = match sources.entry(record.conversation) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(source(core, record.conversation).await?),
        }
        .clone();
        let (state, reason, detail, ended_at) = match &record.state {
            MonitorState::Starting => ("starting", None, None, None),
            MonitorState::Running => ("running", None, None, None),
            MonitorState::Ended {
                reason, detail, at, ..
            } => (
                "ended",
                Some(reason.clone()),
                detail.clone(),
                Some(time_of(*at)),
            ),
        };
        let (exit_code, output, delivered) = match &record.state {
            MonitorState::Ended {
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
        monitors.push(MonitorSummary {
            handle: record.handle(),
            title: record.title.clone(),
            session,
            session_kind,
            state: state.to_owned(),
            reason,
            detail,
            started_at: time_of(record.started_at),
            ended_at,
            deadline: time_of(record.deadline),
            command,
            detached: record.is_detached(),
            exit_code,
            output,
            delivered,
            delivery: Some(delivery_word(record.delivery).to_owned()),
        });
    }
    Ok(monitors)
}

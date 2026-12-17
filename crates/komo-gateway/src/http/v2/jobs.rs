//! `GET /v1/bg`：后台作业清单（`komo bg list`，`docs/slim.md` §5）。登记在 `durable.db` 的
//! `komo.monitors`（存储名沿用旧名），这里只把它翻成协议类型、补上挂它的会话。
//!
//! `POST /v1/bg/{handle}/stop`：停一个后台作业（`komo bg stop`）：先停进程并等进程组退出，再登记
//! `ended{stopped}`；`POST /v1/bg/{handle}/wait`：等它结束（`komo bg wait`）。

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    CommandReply, JobListQuery, JobListResponse, JobSummary, JobWaitRequest,
};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_runtime::durable::harness::orchestration::jobs::{self, JobState};
use komo_tools::tools::detach::DetachedWait;

use crate::http::Api;
use crate::http::error::ApiResult;
use crate::service::durable::sessions::SessionError;
use crate::service::jobs::summaries;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/bg", get(list))
        .route("/v1/bg/{handle}/stop", post(stop))
        .route("/v1/bg/{handle}/wait", post(wait))
}

/// 对话会话里 `komo bg wait` 最多等几秒：同 `bash` 拒绝 10 秒以上 sleep 的限制，对话里不长时间阻塞。
const CONVERSATION_WAIT_SECS: u64 = 9;
/// worker 会话里最多等几秒（不超过 worker 脚本默认的让出时间）。
const WORKER_WAIT_SECS: u64 = 600;

/// `POST /v1/bg/{handle}/wait`：等转后台的命令或脚本结束（`komo bg wait`）。结束了就把
/// 交回正文当场答回去，之后不再作为消息交回；到时还在跑就说还在跑，结束时照常交回。
async fn wait(
    State(api): State<Api>,
    Path(handle): Path<String>,
    Json(request): Json<JobWaitRequest>,
) -> ApiResult<Json<CommandReply>> {
    let core = api.state.core()?;
    let records = jobs::list(&*core.storage)
        .await
        .map_err(SessionError::from)?;
    let found: Vec<_> = parse_handle(&handle)
        .into_iter()
        .filter_map(|id| records.iter().find(|record| record.id == id))
        .collect();
    let [record] = found.as_slice() else {
        return Err(SessionError::NotFound(format!(
            "后台作业 #{}",
            handle.trim_start_matches('#')
        ))
        .into());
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
    let outcome = match core.harness.deps().orchestration.detacher() {
        Some(detacher) => detacher.wait(record.id, Duration::from_secs(secs)).await,
        None => DetachedWait::Gone,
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
            JobState::Ended { reason, .. } => {
                format!("#{short} 已经结束（{reason}），结果当时已交回；这里没留正文。")
            }
            _ => format!(
                "#{short} 现在这一代 Gateway 没有在管它，等不了；要停用 komo bg stop {short}。"
            ),
        },
    };
    Ok(Json(CommandReply {
        text,
        handle: Some(short),
    }))
}

/// 停一个后台作业（短号，带不带 `#` 都行）。已结束的再停是空操作，照样答它现在的样子。
async fn stop(State(api): State<Api>, Path(handle): Path<String>) -> ApiResult<Json<JobSummary>> {
    let core = api.state.core()?;
    let records = jobs::list(&*core.storage)
        .await
        .map_err(SessionError::from)?;
    let mut found: Vec<_> = parse_handle(&handle)
        .into_iter()
        .filter(|id| records.iter().any(|record| record.id == *id))
        .collect();
    if found.len() != 1 {
        return Err(SessionError::NotFound(format!(
            "后台作业 #{}",
            handle.trim_start_matches('#')
        ))
        .into());
    }
    let id = found.remove(0);
    core.stop_job(id, "操作者停下").await?;
    let wanted = short_handle(id);
    summaries(core, true)
        .await?
        .into_iter()
        .find(|summary| summary.handle == wanted)
        .map(Json)
        .ok_or_else(|| SessionError::NotFound(format!("后台作业 #{wanted}")).into())
}

/// 还在跑的在前（按开始时刻），`all` 时已结束的接在后面。
async fn list(
    State(api): State<Api>,
    Query(query): Query<JobListQuery>,
) -> ApiResult<Json<JobListResponse>> {
    let core = api.state.core()?;
    Ok(Json(JobListResponse {
        jobs: summaries(core, query.all).await?,
    }))
}

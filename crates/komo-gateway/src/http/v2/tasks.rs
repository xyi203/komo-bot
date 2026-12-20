//! `/v1/tasks` HTTP 路由：协议转换层，业务都在 `crate::app::worker`。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    CommandReply, TaskListQuery, TaskListResponse, TaskSummary, WorkerSendRequest,
    WorkerStartRequest, WorkerStatusQuery,
};
use komo_kernel::types::ids::ItemId;

use super::sessions::flag;
use crate::http::Api;
use crate::http::error::ApiResult;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/tasks", get(list).post(start))
        .route("/v1/tasks/{id}", get(status))
        .route("/v1/tasks/{id}/inputs", post(send))
        .route("/v1/tasks/{id}/stop", post(stop))
}

#[derive(serde::Deserialize)]
struct TaskPaging {
    limit: Option<u32>,
    cursor: Option<String>,
    goal: Option<ItemId>,
}

async fn list(
    State(api): State<Api>,
    uri: axum::http::Uri,
    Query(paging): Query<TaskPaging>,
) -> ApiResult<Json<TaskListResponse>> {
    let query = TaskListQuery {
        all: flag(uri.query().unwrap_or_default(), "all"),
        limit: paging.limit,
        cursor: paging.cursor,
        goal: paging.goal,
    };
    Ok(Json(api.state.app.workers().list_tasks(query).await?))
}

async fn stop(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<TaskSummary>> {
    Ok(Json(api.state.app.workers().stop(&id).await?))
}

async fn start(
    State(api): State<Api>,
    Json(request): Json<WorkerStartRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.workers().start(request).await?))
}

async fn send(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<WorkerSendRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.workers().send(&id, request).await?))
}

async fn status(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<WorkerStatusQuery>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        api.state
            .app
            .workers()
            .status(&id, query.session.as_ref())
            .await?,
    ))
}

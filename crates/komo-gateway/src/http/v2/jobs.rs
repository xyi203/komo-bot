//! `/v1/bg` HTTP 路由：协议转换层，业务都在 `crate::app::worker::Jobs`。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    CommandReply, JobListQuery, JobListResponse, JobSummary, JobWaitRequest,
};

use crate::http::Api;
use crate::http::error::ApiResult;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/bg", get(list))
        .route("/v1/bg/{handle}/stop", post(stop))
        .route("/v1/bg/{handle}/wait", post(wait))
}

async fn wait(
    State(api): State<Api>,
    Path(handle): Path<String>,
    Json(request): Json<JobWaitRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.jobs().wait(&handle, request).await?))
}

async fn stop(State(api): State<Api>, Path(handle): Path<String>) -> ApiResult<Json<JobSummary>> {
    Ok(Json(api.state.app.jobs().stop(&handle).await?))
}

async fn list(
    State(api): State<Api>,
    Query(query): Query<JobListQuery>,
) -> ApiResult<Json<JobListResponse>> {
    Ok(Json(api.state.app.jobs().list(query.all).await?))
}

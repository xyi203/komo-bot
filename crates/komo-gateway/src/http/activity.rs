//! `GET /v1/activity` 与 `GET /v1/workers/{id}` HTTP 路由。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{ActivityQuery, ActivityResponse, WorkerDetailResponse};

use super::Api;
use super::error::ApiResult;
use crate::service::activity;

/// `GET /v1/activity`
pub async fn overview(
    State(api): State<Api>,
    Query(query): Query<ActivityQuery>,
) -> ApiResult<Json<ActivityResponse>> {
    Ok(Json(activity::overview(&api.state, query).await?))
}

/// `GET /v1/workers/{id}`
pub async fn worker(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<WorkerDetailResponse>> {
    Ok(Json(activity::worker_detail(&api.state, &id).await?))
}

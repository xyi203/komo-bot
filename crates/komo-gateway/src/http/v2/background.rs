//! `/v1/run-records` 与 `/v1/sessions/{id}/receipts`（`docs/redesign-product.md` §4.2、§5）。

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use komo_kernel::protocol::background::{RunReceiptsResponse, RunRecordsQuery, RunRecordsResponse};

use crate::http::Api;
use crate::http::error::ApiResult;
use crate::service::background_runs;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/run-records", get(run_records))
        .route("/v1/sessions/{id}/receipts", get(receipts))
}

/// 看不见的后台会话（运行记录），最新的在前；`?agent=` 只看一个 bot，`?limit=` 默认 50。
async fn run_records(
    State(api): State<Api>,
    Query(query): Query<RunRecordsQuery>,
) -> ApiResult<Json<RunRecordsResponse>> {
    Ok(Json(background_runs::run_records(&api.state, query).await?))
}

/// 这个会话各轮的回执（派出 worker、建定时），按时间先后。
async fn receipts(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<RunReceiptsResponse>> {
    api.state.core()?.session(&id).await?;
    Ok(Json(background_runs::receipts(&api.state, &id).await?))
}

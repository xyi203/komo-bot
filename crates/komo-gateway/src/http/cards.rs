//! 等用户点的卡片与「不用问」的规则（`docs/confirm.md` §4）。

use axum::Json;
use axum::extract::{Path, State};
use komo_kernel::protocol::http::{CardActRequest, CommandReply, PermissionsResponse};

use super::Api;
use super::error::ApiResult;

/// `POST /v1/cards/{id}`
pub async fn act(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<CardActRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.cards().act(&id, request).await?))
}

/// `GET /v1/permissions`
pub async fn permissions(State(api): State<Api>) -> ApiResult<Json<PermissionsResponse>> {
    Ok(Json(api.state.app.cards().permissions().await?))
}

/// `DELETE /v1/permissions/{id}`
pub async fn forget(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<PermissionsResponse>> {
    Ok(Json(api.state.app.cards().forget(&id).await?))
}

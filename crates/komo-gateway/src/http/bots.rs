//! `/v1/bots`（`docs/lean.md` §9.7、§9.8：主页 = bot）：bot 列表与状态、新建、设置。
//! 每个 bot 的文档（`SOUL.md`、`MEMORY.md`、主题）在 [`super::documents`]。
//! 业务在 [`komo_app::bot`]；这里只做协议转换。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotGreeting, BotListResponse, BotRow,
    BotTemplateListResponse, BotUpdateRequest, TaskListResponse,
};

use super::Api;
use super::error::ApiResult;

/// `GET /v1/bots`
pub async fn list(State(api): State<Api>) -> ApiResult<Json<BotListResponse>> {
    Ok(Json(api.state.app.bots().list().await?))
}

/// `POST /v1/bots`
pub async fn create(
    State(api): State<Api>,
    Json(request): Json<BotCreateRequest>,
) -> ApiResult<Json<BotRow>> {
    Ok(Json(api.state.app.bots().create(request).await?))
}

/// `GET /v1/bot-templates`：新建 bot 时 `template` 可以填的几项。
pub async fn templates(State(api): State<Api>) -> Json<BotTemplateListResponse> {
    Json(api.state.app.bots().templates())
}

/// `GET /v1/bots/{id}/greeting`：空对话的开场白。
pub async fn greeting(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotGreeting>> {
    Ok(Json(api.state.app.bots().greeting(&id).await?))
}

/// `GET /v1/bots/{id}/activity`：活动面板里归这个 bot 的几块。
pub async fn activity(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotActivity>> {
    Ok(Json(api.state.app.bots().activity(&id).await?))
}

/// `GET /v1/bots/{id}/archived-workers`：这个 bot 名下已归档的 worker。
pub async fn archived_workers(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskListResponse>> {
    Ok(Json(api.state.app.bots().archived_workers(&id).await?))
}

/// `GET /v1/bots/{id}`
pub async fn detail(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<BotDetail>> {
    Ok(Json(api.state.app.bots().detail(&id).await?))
}

/// `PUT /v1/bots/{id}`：改名字、头像、用途、模型、effort、沙箱档位。
pub async fn update(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<BotUpdateRequest>,
) -> ApiResult<Json<BotDetail>> {
    Ok(Json(api.state.app.bots().update(&id, request).await?))
}

/// `DELETE /v1/bots/{id}`：软删。
pub async fn delete(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    api.state.app.bots().delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

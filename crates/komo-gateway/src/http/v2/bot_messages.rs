//! 网页看 bot 之间的往来（`docs/redesign-bots.md` §3）与用户换事项负责人（§4），业务在
//! `app::bot::bot_messages`。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{BotMessagesResponse, ItemAssignRequest};
use serde::Deserialize;

use crate::http::Api;
use crate::http::error::ApiResult;
use komo_app::bot::bot_messages;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/bots/{id}/messages", get(of_bot))
        .route("/v1/matters/{id}/assignee", post(assign))
}

#[derive(Debug, Default, Deserialize)]
struct LimitQuery {
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /v1/bots/{id}/messages`：bot 面板的「最近往来」。
async fn of_bot(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<LimitQuery>,
) -> ApiResult<Json<BotMessagesResponse>> {
    let messages =
        bot_messages::of_bot(api.state.bots(), &id, query.limit.unwrap_or(30).min(200)).await?;
    Ok(Json(BotMessagesResponse { messages }))
}

/// `POST /v1/matters/{id}/assignee`：事项详情的「负责人」菜单（用户做的，不收 Run 身份）。
async fn assign(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ItemAssignRequest>,
) -> ApiResult<StatusCode> {
    bot_messages::assign(api.state.bots(), &id, &request.assignee, request.note).await?;
    Ok(StatusCode::NO_CONTENT)
}

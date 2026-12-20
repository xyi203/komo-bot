//! Item 的评论、提问与答复（`komo item comment [--ask]` / `answer`，`docs/slim.md` §6）。
//!
//! 只做协议转换：解析请求 → 调 [`crate::app::item::Items`] → 写响应。

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    ItemAnswerRequest, ItemAskRequest, ItemNoteReply, ItemNoteRequest,
};
use komo_kernel::types::ids::ItemId;

use crate::http::Api;
use crate::http::error::ApiResult;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/matters/{id}/note", post(note))
        .route("/v1/matters/{id}/ask", post(ask))
        .route("/v1/matters/{id}/answer", post(answer))
}

/// `POST /v1/matters/{id}/note`
async fn note(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ItemNoteRequest>,
) -> ApiResult<Json<ItemNoteReply>> {
    Ok(Json(
        api.state
            .item_ops()
            .note(ItemId::from_raw(id), request)
            .await?,
    ))
}

/// `POST /v1/matters/{id}/ask`
async fn ask(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ItemAskRequest>,
) -> ApiResult<Json<ItemNoteReply>> {
    Ok(Json(
        api.state
            .item_ops()
            .ask(ItemId::from_raw(id), request)
            .await?,
    ))
}

/// `POST /v1/matters/{id}/answer`
async fn answer(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ItemAnswerRequest>,
) -> ApiResult<Json<ItemNoteReply>> {
    Ok(Json(
        api.state
            .item_ops()
            .answer(ItemId::from_raw(id), request)
            .await?,
    ))
}

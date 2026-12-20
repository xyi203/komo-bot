//! `/v1/matters`：Item（`docs/slim.md` §6；路径里的 `matters` 是历史名）。
//!
//! 只做协议转换：解析请求 → 调 [`crate::app::item::Items`] → 写响应。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{
    ItemActionRequest, ItemAddRequest, ItemChatResponse, ItemDetail, ItemListQuery,
    ItemListResponse, ItemShowQuery,
};
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::ItemVerb;

use super::Api;
use super::error::{ApiFailure, ApiResult};

/// `GET /v1/matters`：默认只列未结案的，`all=true` 带上结案的。
pub async fn list(
    State(api): State<Api>,
    Query(query): Query<ItemListQuery>,
) -> ApiResult<Json<ItemListResponse>> {
    Ok(Json(api.state.item_ops().list(query).await?))
}

/// `GET /v1/matters/{id}`
pub async fn show(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<ItemShowQuery>,
) -> ApiResult<Json<ItemDetail>> {
    Ok(Json(
        api.state
            .item_ops()
            .show(ItemId::from_raw(id), query)
            .await?,
    ))
}

/// `POST /v1/matters/{id}/chat`
pub async fn bind_chat(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<ItemChatResponse>> {
    Ok(Json(
        api.state.item_ops().bind_chat(ItemId::from_raw(id)).await?,
    ))
}

/// `DELETE /v1/matters/{id}/chat`
pub async fn unbind_chat(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<ItemChatResponse>> {
    Ok(Json(
        api.state
            .item_ops()
            .unbind_chat(ItemId::from_raw(id))
            .await?,
    ))
}

/// `POST /v1/matters`：新建，缺省 `in_progress`。
pub async fn add(
    State(api): State<Api>,
    Json(request): Json<ItemAddRequest>,
) -> ApiResult<Json<ItemDetail>> {
    Ok(Json(
        api.state.item_ops().add(&api.idempotency, request).await?,
    ))
}

/// `POST /v1/matters/{id}/{action}`
pub async fn act(
    State(api): State<Api>,
    Path((id, action)): Path<(String, String)>,
    Json(request): Json<ItemActionRequest>,
) -> ApiResult<Json<ItemDetail>> {
    let verb = action.parse::<ItemVerb>().map_err(ApiFailure::invalid)?;
    Ok(Json(
        api.state
            .item_ops()
            .act(&api.idempotency, ItemId::from_raw(id), verb, request)
            .await?,
    ))
}

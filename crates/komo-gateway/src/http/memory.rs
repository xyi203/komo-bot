//! `/v1/memory/*` 与 `/v1/memory-provider`（`docs/lean.md` §5）：Hindsight 的召回、手动记、清单与一次性迁移。
//! 作用域只由会话决定，规则在 [`komo_app::memory::ops`]。

use axum::Json;
use axum::extract::{Query, State};
use komo_kernel::protocol::http::{
    MemoryMigrateRequest, MemoryMigrateResponse, MemoryRecallRequest, MemoryRecallResponse,
    MemoryRetainRequest, MemoryRetainResponse, ProviderMemoryList, ProviderMemoryQuery,
};

use super::Api;
use super::error::ApiResult;
use komo_app::memory::ops;

/// `POST /v1/memory/recall`
pub async fn recall(
    State(api): State<Api>,
    Json(request): Json<MemoryRecallRequest>,
) -> ApiResult<Json<MemoryRecallResponse>> {
    Ok(Json(ops::recall(api.state.memories(), request).await?))
}

/// `POST /v1/memory/retain`
pub async fn retain(
    State(api): State<Api>,
    Json(request): Json<MemoryRetainRequest>,
) -> ApiResult<Json<MemoryRetainResponse>> {
    Ok(Json(ops::retain(api.state.memories(), request).await?))
}

/// `POST /v1/memory/forget`
pub async fn forget(
    State(api): State<Api>,
    Json(request): Json<komo_kernel::protocol::http::MemoryForgetRequest>,
) -> ApiResult<Json<komo_kernel::protocol::http::CommandReply>> {
    let text = komo_app::memory::docs::forget(api.state.memories(), request).await?;
    Ok(Json(komo_kernel::protocol::http::CommandReply {
        handle: None,
        text,
    }))
}

/// `POST /v1/memory/edit`：`komo memory add / replace / write`、`komo soul edit`。
pub async fn edit(
    State(api): State<Api>,
    Json(request): Json<komo_kernel::protocol::http::MemoryEditRequest>,
) -> ApiResult<Json<komo_kernel::protocol::http::CommandReply>> {
    let text = komo_app::memory::docs::edit(api.state.memories(), request).await?;
    Ok(Json(komo_kernel::protocol::http::CommandReply {
        handle: None,
        text,
    }))
}

/// `POST /v1/memory/read`：`komo memory read`。
pub async fn read(
    State(api): State<Api>,
    Json(request): Json<komo_kernel::protocol::http::MemoryReadRequest>,
) -> ApiResult<Json<komo_kernel::protocol::http::CommandReply>> {
    let text = komo_app::memory::docs::read(api.state.memories(), request).await?;
    Ok(Json(komo_kernel::protocol::http::CommandReply {
        handle: None,
        text,
    }))
}

/// `GET /v1/memory-provider`：Hindsight 存着的条目，一页，记忆页只读展示。没配记忆服务回一个空的；问不通也
/// 是 200，原因写在 `error`。
pub async fn provider(
    State(api): State<Api>,
    Query(query): Query<ProviderMemoryQuery>,
) -> ApiResult<Json<ProviderMemoryList>> {
    Ok(Json(ops::list(api.state.memories(), query).await))
}

/// `POST /v1/memory/migrate`：内置记忆 → Hindsight，一次性、可重跑。
pub async fn migrate(
    State(api): State<Api>,
    Json(request): Json<MemoryMigrateRequest>,
) -> ApiResult<Json<MemoryMigrateResponse>> {
    Ok(Json(ops::migrate(api.state.memories(), request).await?))
}

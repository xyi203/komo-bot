//! `/v1/vault`：给 Bot 用的密钥（`docs/vault.md` §5）。没有任何一个接口交出值。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_app::chat::agent_env::secrets;
use komo_kernel::protocol::http::{VaultListQuery, VaultPutRequest, VaultResponse};

use super::Api;
use super::error::ApiResult;

/// `GET /v1/vault`；带 `session` 时只列那个会话能用的（`context.secrets` 在 Run 里这样查）。
pub async fn list(
    State(api): State<Api>,
    Query(query): Query<VaultListQuery>,
) -> ApiResult<Json<VaultResponse>> {
    let app = &api.state.app;
    Ok(Json(
        secrets::list(&app.base, query.session.as_ref()).await?,
    ))
}

/// `PUT /v1/vault/{name}`
pub async fn put(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(request): Json<VaultPutRequest>,
) -> ApiResult<Json<VaultResponse>> {
    Ok(Json(secrets::put(&api.state.app.base, &name, request)?))
}

/// `DELETE /v1/vault/{name}`
pub async fn remove(
    State(api): State<Api>,
    Path(name): Path<String>,
) -> ApiResult<Json<VaultResponse>> {
    Ok(Json(api.state.app.base.vault.remove(&name)?))
}

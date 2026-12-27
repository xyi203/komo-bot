//! `/v1/tailscale`：设置里的 Tailscale 开关。实现在 [`crate::tailscale`]。

use axum::Json;
use axum::extract::State;
use komo_kernel::protocol::http::{EnabledRequest, TailscaleStatus};

use super::Api;
use super::error::ApiResult;

/// `GET /v1/tailscale`
pub async fn status(State(api): State<Api>) -> Json<TailscaleStatus> {
    Json(api.tailscale.status().await)
}

/// `PUT /v1/tailscale`：打开或关掉。打开马上返回，登录的进展接着用 `GET` 看。
pub async fn set(
    State(api): State<Api>,
    Json(request): Json<EnabledRequest>,
) -> ApiResult<Json<TailscaleStatus>> {
    let status = if request.enabled {
        api.tailscale.enable().await?
    } else {
        api.tailscale.disable().await?
    };
    Ok(Json(status))
}

/// `DELETE /v1/tailscale`：退出 Tailscale 登录，顺带关掉。
pub async fn sign_out(State(api): State<Api>) -> ApiResult<Json<TailscaleStatus>> {
    Ok(Json(api.tailscale.sign_out().await?))
}

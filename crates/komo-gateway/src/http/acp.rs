//! 设置页「模型 → Agent」（`docs/acp.md` §1）：`GET /v1/acp`、`PUT` / `DELETE /v1/acp/{name}`、
//! `POST /v1/acp/{name}/check`。还有驱动对话的 agent 用的 MCP 端点 `POST /mcp/agent`（§6）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use komo_kernel::protocol::http::{AcpAgentRequest, AcpAgentsResponse, AcpCheckResponse};

use super::Api;
use super::error::ApiResult;

pub async fn list(State(api): State<Api>) -> Json<AcpAgentsResponse> {
    Json(api.state.app.config_ops().agents())
}

/// 加一个或者改几项，持久（写 `[acp.agents.<name>]`），下一次调用起按新的来。
pub async fn put(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(request): Json<AcpAgentRequest>,
) -> ApiResult<Json<AcpAgentsResponse>> {
    let ops = api.state.app.config_ops();
    Ok(Json(ops.put_agent(&name, &request).await?))
}

pub async fn remove(
    State(api): State<Api>,
    Path(name): Path<String>,
) -> ApiResult<Json<AcpAgentsResponse>> {
    Ok(Json(api.state.app.config_ops().remove_agent(&name).await?))
}

/// 等它握完手，最多一两分钟。
pub async fn check(
    State(api): State<Api>,
    Path(name): Path<String>,
) -> ApiResult<Json<AcpCheckResponse>> {
    Ok(Json(api.state.app.config_ops().check_agent(&name).await?))
}

/// 一条消息一个 JSON 答复；不开事件流，所以没有 `GET`。
pub async fn tools(
    State(api): State<Api>,
    headers: HeaderMap,
    Json(message): Json<serde_json::Value>,
) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    match api.state.app.desk.answer(token, &message).await {
        Ok(Some(reply)) => Json(reply).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(_) => StatusCode::UNAUTHORIZED.into_response(),
    }
}

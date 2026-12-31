//! `/v1/direct`：手机直连。实现在 [`crate::easytier`]。

use std::convert::Infallible;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::stream;
use tokio::io::AsyncReadExt;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use crate::easytier::DirectConfig;

/// `GET /v1/direct`：连直连要的网络名、密钥和地址。没开就是 404，手机照常走公开地址。
pub async fn config(State(api): State<Api>) -> ApiResult<Json<DirectConfig>> {
    let config = api.easytier.config().await;
    config
        .map(Json)
        .ok_or_else(|| ApiFailure::not_found("/v1/direct"))
}

/// `GET /v1/direct/relay`：开一条接头。SSE 的第一帧是编号，后面每帧是一段 base64。
pub async fn relay(State(api): State<Api>) -> ApiResult<Response> {
    let relay = api.easytier.open_relay().await;
    let relay = relay.ok_or_else(|| ApiFailure::not_found("/v1/direct/relay"))?;
    let first = Some(format!("event: open\ndata: {}\n\n", relay.id));
    let body = stream::unfold((relay, first), |(mut relay, first)| async move {
        if let Some(first) = first {
            return Some((Ok::<_, Infallible>(first), (relay, None)));
        }
        let mut chunk = vec![0; 16 * 1024];
        match relay.down.read(&mut chunk).await {
            Ok(0) | Err(_) => None,
            Ok(n) => {
                let frame = format!("data: {}\n\n", STANDARD.encode(&chunk[..n]));
                Some((Ok(frame), (relay, None)))
            }
        }
    });
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(body))
        .expect("SSE 响应"))
}

/// `POST /v1/direct/relay/{id}`：手机往接头里发一段原始字节。
pub async fn relay_send(
    State(api): State<Api>,
    Path(id): Path<String>,
    data: Bytes,
) -> ApiResult<StatusCode> {
    if api.easytier.send(&id, &data).await {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiFailure::not_found("/v1/direct/relay"))
    }
}

/// `GET /.well-known/acme-challenge/{token}`：Let's Encrypt 核对域名时来问的，答案在 `komo-direct` 那里。
pub async fn challenge(
    State(api): State<Api>,
    Path(token): Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    let Some(helper) = api.easytier.helper().await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // 不走系统代理：目标是本机。
    let Ok(client) = reqwest::Client::builder().no_proxy().build() else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let Ok(mut url) = reqwest::Url::parse(&helper) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if let Ok(mut path) = url.path_segments_mut() {
        path.extend([".well-known", "acme-challenge", &token]);
    }
    let mut request = client.get(url);
    if let Some(host) = headers.get(header::HOST) {
        request = request.header(header::HOST, host);
    }
    let Ok(answer) = request.send().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = answer.status();
    (status, answer.bytes().await.unwrap_or_default()).into_response()
}

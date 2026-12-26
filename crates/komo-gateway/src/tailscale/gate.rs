//! 单独那个监听的入口：核对请求确实由 `tailscale serve` 转来、来人是本人，再交给同一张路由表。

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{OriginalUri, Request, State};
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use tokio::sync::watch;

use super::{Saved, TailscaleCaller};
use crate::auth::constant_time_eq;
use crate::http::mcp::result_page;
use crate::web::hostname;

struct Gate {
    login: String,
    dns_name: String,
    secret: String,
    main_listen: SocketAddr,
    stopped: watch::Receiver<bool>,
}

/// 给路由表套上入口。外层路由器自己没有路由，一切走 fallback，所以这一层改写路径在内层匹配之前。
pub(super) fn wrap(
    router: Router,
    saved: &Saved,
    main_listen: SocketAddr,
    stopped: watch::Receiver<bool>,
) -> Router {
    let gate = Arc::new(Gate {
        login: saved.login.clone(),
        dns_name: saved.dns_name.clone(),
        secret: saved.secret.clone(),
        main_listen,
        stopped,
    });
    Router::new()
        .fallback_service(router)
        .layer(axum::middleware::from_fn_with_state(gate, check))
}

/// 等到开关关掉（或持有它的那一头没了）。
pub(super) async fn until(mut stopped: watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stopped| *stopped).await;
}

async fn check(State(gate): State<Arc<Gate>>, mut request: Request, next: Next) -> Response {
    // 没有密钥的一律当没有这个地方，不解释。
    let Some(uri) = strip_secret(request.uri(), &gate.secret) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if *gate.stopped.borrow() || !allowed(request.headers(), &gate) {
        return result_page(
            StatusCode::FORBIDDEN,
            "这里进不去",
            &format!(
                "这个地址只给打开它的那个 Tailscale 账号用。确认这台设备登录的是同一个账号；如果就在运行 Komo 的电脑上，直接打开 http://{}。",
                gate.main_listen
            ),
        );
    }
    *request.uri_mut() = uri.clone();
    request.extensions_mut().insert(OriginalUri(uri));
    request.extensions_mut().insert(TailscaleCaller {
        login: gate.login.clone(),
    });
    let mut response = next.run(request).await;
    // 身份是自动带上的，不许别的网站把 Komo 嵌进页面里骗点击。
    response
        .headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    let streaming = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"text/event-stream"));
    if streaming {
        // 开关一关，开着的事件流立刻断。
        let stopped = until(gate.stopped.clone());
        return response
            .map(|body| Body::from_stream(body.into_data_stream().take_until(Box::pin(stopped))));
    }
    response
}

/// `/<密钥>/路径?参数` → `/路径?参数`；不是以密钥开头就是 `None`。
fn strip_secret(uri: &Uri, secret: &str) -> Option<Uri> {
    let path = uri.path().strip_prefix('/')?;
    let (first, rest) = match path.find('/') {
        Some(end) => path.split_at(end),
        None => (path, "/"),
    };
    if secret.is_empty() || !constant_time_eq(first.as_bytes(), secret.as_bytes()) {
        return None;
    }
    let target = match uri.query() {
        Some(query) => format!("{rest}?{query}"),
        None => rest.to_string(),
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(target.parse::<PathAndQuery>().ok()?);
    Uri::from_parts(parts).ok()
}

fn allowed(headers: &HeaderMap, gate: &Gate) -> bool {
    let only = |name: &str| {
        let mut values = headers.get_all(name).iter();
        let first = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(first)
    };
    !headers.contains_key("tailscale-funnel-request")
        && only("host").is_some_and(|host| hostname(host) == gate.dns_name)
        && only("tailscale-user-login").is_some_and(|login| login.eq_ignore_ascii_case(&gate.login))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secret_is_taken_off_and_nothing_else_changes() {
        let strip =
            |uri: &str| strip_secret(&uri.parse().unwrap(), "s3cret").map(|uri| uri.to_string());
        assert_eq!(strip("/s3cret").as_deref(), Some("/"));
        assert_eq!(strip("/s3cret/").as_deref(), Some("/"));
        assert_eq!(strip("/s3cret?a=1").as_deref(), Some("/?a=1"));
        assert_eq!(
            strip("/s3cret/v1/x%2Fy?a=1&b=%20").as_deref(),
            Some("/v1/x%2Fy?a=1&b=%20")
        );
        for bad in ["/", "/v1/bots", "/s3cretx/v1", "/s3cre/v1", "/a/s3cret/v1"] {
            assert_eq!(strip(bad), None, "{bad}");
        }
        assert_eq!(strip_secret(&"//v1".parse().unwrap(), ""), None);
    }
}

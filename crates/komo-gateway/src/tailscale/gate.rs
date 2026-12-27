//! 单独那个监听的入口：核对请求确实由 `komo-tailscale` 转来、来人是本人，再交给同一张路由表。

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use tokio::sync::watch;

use super::TailscaleCaller;
use super::sidecar::{self, Report};
use crate::auth::constant_time_eq;
use crate::http::mcp::result_page;
use crate::web::hostname;

const SECRET: &str = "komo-tailscale-secret";
const LOGIN: &str = "komo-tailscale-login";

struct Gate {
    secret: String,
    /// Komo 这台设备现在的名字和账号，跟着 `komo-tailscale` 报的走。
    report: watch::Receiver<Report>,
    stopped: watch::Receiver<bool>,
}

pub(super) fn wrap(
    router: Router,
    secret: &str,
    report: watch::Receiver<Report>,
    stopped: watch::Receiver<bool>,
) -> Router {
    let gate = Arc::new(Gate {
        secret: secret.to_string(),
        report,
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
    let known = only(request.headers(), SECRET)
        .is_some_and(|secret| constant_time_eq(secret.as_bytes(), gate.secret.as_bytes()));
    if !known {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(login) = allowed(request.headers(), &gate) else {
        return result_page(
            StatusCode::FORBIDDEN,
            "这里进不去",
            "这个地址只给打开它的那个 Tailscale 账号用。确认这台设备登录的是同一个账号。",
        );
    };
    request.headers_mut().remove(SECRET);
    request.headers_mut().remove(LOGIN);
    request.extensions_mut().insert(TailscaleCaller { login });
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

/// 是本人就给出账号。
fn allowed(headers: &HeaderMap, gate: &Gate) -> Option<String> {
    let owner = gate.report.borrow();
    let ok = !*gate.stopped.borrow()
        && owner.state == sidecar::State::Ready
        && !owner.login.is_empty()
        && only(headers, "host").is_some_and(|host| hostname(host) == owner.name)
        && only(headers, LOGIN).is_some_and(|login| login.eq_ignore_ascii_case(&owner.login));
    ok.then(|| owner.login.clone())
}

/// 恰好出现一次的头；重复了不猜哪个是真的。
fn only<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

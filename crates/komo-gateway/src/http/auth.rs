//! 登录相关的路由（`docs/redesign.md` §2.9）：
//!
//! | 路由 | 登录 | 作用 |
//! |---|---|---|
//! | `GET /auth/login[?provider=google][&next=/路径][&app=<S256>]` | 不要 | 跳去 OIDC 提供方（授权码 + PKCE）；`app` 是手机 App 发起的 |
//! | `GET /auth/callback` | 不要 | 提供方回调：校验、核对名单、种会话 cookie、跳回网页 |
//! | `GET /auth/app?code=…&verifier=…[&next=/路径]` | 不要（码加 verifier 即凭据） | 手机 App 在系统浏览器里登录完，回来领会话 cookie |
//! | `POST /auth/logout` | 不要 | 吊销当前会话、清 cookie |
//! | `GET /auth/me` | 不要 | 当前登录状态（永远 200），网页据此决定要不要跳登录 |
//! | `POST /v1/auth/local-link` | 本机令牌 | 发一条一次性的本机登录链接（`komo gateway start` 用） |
//! | `GET /auth/local?code=…[&next=/路径]` | 不要（码即凭据） | 核销链接、种会话 cookie、跳回网页 |
//! | `GET /v1/auth/sessions` | 要 | 登录状态清单 |
//! | `DELETE /v1/auth/sessions/{id}` | 要 | 吊销一条 |
//!
//! 浏览器直接打开的几条（login / callback）出错时回一张简单的 HTML 页，不回
//! JSON：人看得懂比机器读得懂要紧。

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use komo_kernel::protocol::http::{
    AuthMeResponse, AuthProvider, AuthRevokeResponse, AuthSessionsResponse, ErrorCode,
    LocalLinkResponse,
};
use serde::Deserialize;

use crate::auth::{
    APP_RETURN_URL, AuthError, Authed, Credential, Finished, LOCAL_SUBJECT, LOGIN_COOKIE, safe_next,
};
use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::oidc::IdentityClaims;
use crate::web::{cookie_value, same_origin};

#[derive(Debug, Deserialize)]
pub struct LoginQuery {
    next: Option<String>,
    provider: Option<AuthProvider>,
    app: Option<String>,
}

/// `GET /auth/login`：记下临时状态，种绑定浏览器的 cookie，跳去提供方（回调落在请求进来的那个公开地址）。
pub async fn login(
    State(api): State<Api>,
    headers: HeaderMap,
    Query(query): Query<LoginQuery>,
) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let begun = api
        .auth
        .begin(
            query.provider.unwrap_or(AuthProvider::Oidc),
            safe_next(query.next.as_deref()),
            host,
            query.app,
        )
        .await;
    match begun {
        Ok((url, state)) => {
            let mut response = redirect(&url);
            append_cookie(&mut response, &api.auth.login_cookie(&state));
            response
        }
        Err(error) => error_page(&error),
    }
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /auth/callback`
pub async fn callback(
    State(api): State<Api>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    // 提供方自己拒绝（用户点了取消、账号被停 …）：错误码是它的，原样告诉人，页面里转义。
    if let Some(error) = query.error.as_deref() {
        let mut response = page(
            StatusCode::FORBIDDEN,
            "登录没有完成",
            &format!("身份提供方返回：{error}"),
        );
        append_cookie(&mut response, &api.auth.clear_login_cookie());
        return response;
    }
    let (Some(code), Some(state)) = (query.code.as_deref(), query.state.as_deref()) else {
        return page(
            StatusCode::BAD_REQUEST,
            "登录没有完成",
            "回调缺少 code 或 state",
        );
    };
    let bound = cookie_value(&headers, LOGIN_COOKIE);
    let finished = api.auth.finish(state, bound.as_deref(), code).await;
    let mut response = match finished {
        Ok(Finished {
            claims,
            app: Some(challenge),
            ..
        }) => app_page(&api.auth.issue_app_code(claims, challenge)),
        Ok(Finished { claims, next, .. }) => sign_in(&api, &headers, &claims, &next).await,
        Err(error) => error_page(&error),
    };
    // 临时 cookie 用完即清，不管成败。
    append_cookie(&mut response, &api.auth.clear_login_cookie());
    response
}

async fn sign_in(api: &Api, headers: &HeaderMap, claims: &IdentityClaims, next: &str) -> Response {
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match api
        .auth
        .issue_web(&claims.subject, claims.email.as_deref(), user_agent)
        .await
    {
        Ok(token) => {
            let mut response = redirect(next);
            append_cookie(&mut response, &api.auth.session_cookie(&token));
            response
        }
        Err(error) => error_page(&error),
    }
}

#[derive(Debug, Deserialize)]
pub struct AppQuery {
    code: String,
    verifier: String,
    next: Option<String>,
}

/// `GET /auth/app?code=…&verifier=…`
pub async fn app_login(
    State(api): State<Api>,
    headers: HeaderMap,
    Query(query): Query<AppQuery>,
) -> Response {
    match api.auth.redeem_app_code(&query.code, &query.verifier) {
        Some(claims) => sign_in(&api, &headers, &claims, &safe_next(query.next.as_deref())).await,
        None => error_page(&AuthError::BadState),
    }
}

/// `POST /auth/logout`
pub async fn logout(State(api): State<Api>, headers: HeaderMap) -> ApiResult<Response> {
    // 有 cookie 就是浏览器在退：核对 Origin，免得别的站点替你退出（成本低，顺手挡）。
    if cookie_value(&headers, crate::auth::SESSION_COOKIE).is_some()
        && !same_origin(&headers, &api.auth.public_origins())
    {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "退出登录要求 Origin 与 Host（或公开地址）同源",
        ));
    }
    api.auth.logout(&headers).await.map_err(api_failure)?;
    let mut response = Json(serde_json::json!({})).into_response();
    append_cookie(&mut response, &api.auth.clear_session_cookie());
    no_store(&mut response);
    Ok(response)
}

/// `GET /auth/me`
pub async fn me(State(api): State<Api>, headers: HeaderMap) -> ApiResult<Response> {
    let authed = api
        .auth
        .authenticate(&headers, &axum::http::Method::GET)
        .await?;
    let mut response = Json(me_body(&api, authed)).into_response();
    no_store(&mut response);
    Ok(response)
}

/// 登录状态；`first-screen` 也带这一份。
pub(super) fn me_body(api: &Api, authed: Option<Authed>) -> AuthMeResponse {
    match authed {
        Some(authed) => AuthMeResponse {
            authenticated: true,
            oidc_configured: api.auth.oidc_configured(),
            providers: api.auth.providers(),
            credential: Some(authed.credential.kind()),
            session_id: authed.credential.session_id().map(str::to_string),
            subject: authed.subject,
            email: authed.email,
        },
        None => AuthMeResponse {
            authenticated: false,
            oidc_configured: api.auth.oidc_configured(),
            providers: api.auth.providers(),
            credential: None,
            subject: None,
            email: None,
            session_id: None,
        },
    }
}

/// `POST /v1/auth/local-link`：只认本机令牌。网页会话不能再铸一条网页会话出来——
/// 否则远程的登录就能绕过 OIDC 名单，给任意浏览器开会话。
pub async fn local_link(
    State(api): State<Api>,
    axum::Extension(credential): axum::Extension<Credential>,
) -> ApiResult<Response> {
    if credential != Credential::Local {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "本机登录链接只发给本机令牌（runtime/gateway.json）",
        ));
    }
    let code = api.auth.issue_local_link();
    let mut response = Json(LocalLinkResponse {
        path: format!("/auth/local?code={code}"),
    })
    .into_response();
    no_store(&mut response);
    Ok(response)
}

#[derive(Debug, Deserialize)]
pub struct LocalQuery {
    code: Option<String>,
    next: Option<String>,
}

/// `GET /auth/local?code=…`：浏览器打开 `komo gateway start` 给的链接，换一个网页会话。
pub async fn local_login(
    State(api): State<Api>,
    headers: HeaderMap,
    Query(query): Query<LocalQuery>,
) -> Response {
    let redeemed = query
        .code
        .as_deref()
        .is_some_and(|code| api.auth.redeem_local_link(code));
    if !redeemed {
        return page(
            StatusCode::UNAUTHORIZED,
            "登录链接无效",
            "这条链接已经用过或过期了（两分钟内有效）。在跑 Gateway 的机器上重新运行 komo gateway start。",
        );
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match api.auth.issue_web(LOCAL_SUBJECT, None, user_agent).await {
        Ok(token) => {
            let mut response = redirect(&safe_next(query.next.as_deref()));
            append_cookie(&mut response, &api.auth.session_cookie(&token));
            response
        }
        Err(error) => error_page(&error),
    }
}

/// `GET /v1/auth/sessions`
pub async fn sessions(
    State(api): State<Api>,
    axum::Extension(credential): axum::Extension<Credential>,
) -> ApiResult<Json<AuthSessionsResponse>> {
    let sessions = api
        .auth
        .list(credential.session_id())
        .await
        .map_err(api_failure)?;
    Ok(Json(AuthSessionsResponse { sessions }))
}

/// `DELETE /v1/auth/sessions/{id}`
pub async fn revoke(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<AuthRevokeResponse>> {
    if api.auth.revoke(&id).await.map_err(api_failure)? {
        Ok(Json(AuthRevokeResponse { revoked: true }))
    } else {
        Err(ApiFailure::not_found(format!("登录状态 {id}")))
    }
}

// ---------------------------------------------------------------- 小件

fn api_failure(error: AuthError) -> ApiFailure {
    match error {
        AuthError::NotConfigured => ApiFailure::new(ErrorCode::NotFound, error.to_string()),
        AuthError::BadRequest(message) => ApiFailure::new(ErrorCode::InvalidRequest, message),
        AuthError::BadState => ApiFailure::new(ErrorCode::Unauthorized, error.to_string()),
        AuthError::Denied => ApiFailure::new(ErrorCode::Denied, error.to_string()),
        AuthError::Provider(message) | AuthError::Internal(message) => {
            ApiFailure::new(ErrorCode::Internal, message)
        }
    }
}

/// 303 跳转（`GET` 导航最稳妥的一种），带 `no-store`。
fn redirect(location: &str) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    match HeaderValue::from_str(location) {
        Ok(value) => {
            response.headers_mut().insert(header::LOCATION, value);
        }
        Err(_) => {
            return page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "登录没有完成",
                "跳转地址不合法",
            );
        }
    }
    no_store(&mut response);
    response
}

fn append_cookie(response: &mut Response, cookie: &str) {
    if let Ok(value) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

pub(super) fn no_store(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

/// 系统浏览器里登录完的那一页：自己跳回 App，有的浏览器不让自动跳，留一个按钮。
fn app_page(code: &str) -> Response {
    let url = format!("{APP_RETURN_URL}?code={code}");
    html(
        StatusCode::OK,
        "登录好了",
        &format!(
            "<meta http-equiv=\"refresh\" content=\"0;url={url}\"><p><a href=\"{url}\">回到 Komo</a></p>"
        ),
    )
}

/// 登录失败的页面。状态码与说法按失败的种类分。
fn error_page(error: &AuthError) -> Response {
    let (status, title) = match error {
        AuthError::NotConfigured => (StatusCode::NOT_FOUND, "没有配置登录"),
        AuthError::BadRequest(_) | AuthError::BadState => (StatusCode::BAD_REQUEST, "登录没有完成"),
        AuthError::Denied => (StatusCode::FORBIDDEN, "不允许登录"),
        AuthError::Provider(_) => (StatusCode::BAD_GATEWAY, "身份提供方不可用"),
        AuthError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "登录没有完成"),
    };
    page(status, title, &error.to_string())
}

/// 一张只有标题与一句话的 HTML 页（内容转义；不引外部资源）。
fn page(status: StatusCode, title: &str, detail: &str) -> Response {
    let rest = format!("<p>{}</p><p><a href=\"/\">重新登录</a></p>", escape(detail));
    html(status, title, &rest)
}

fn html(status: StatusCode, title: &str, rest: &str) -> Response {
    let body = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title><body style=\"font-family:system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;line-height:1.6\"><h1 style=\"font-size:1.25rem\">{title}</h1>{rest}</body></html>",
        title = escape(title),
    );
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    response
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_is_escaped() {
        assert_eq!(
            escape("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }
}

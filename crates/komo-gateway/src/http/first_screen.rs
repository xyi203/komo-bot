//! `GET /v1/first-screen[?bot=…|session=…]`：打开网页要的三样一次给齐：登录状态、bot 列表、要打开的那段对话的末尾
//! （与 `events?last=100&lean=true` 同一份）。网页壳里的一小段脚本一落地就取它，不等网页的脚本下完（`docs/web.md` §4）。
//!
//! 不挂登录那一层：没登录照样回 200，只有登录状态。列表或对话读不出来就不带那一项，网页照常去单独的接口取，错误在那里报。

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::response::Response;
use komo_kernel::protocol::http::{BotListResponse, FirstScreenQuery};
use serde_json::{Map, Value, json};

use super::Api;
use super::error::ApiResult;
use super::v2::events;
use crate::auth::Authed;
use crate::web::accepts_gzip;

pub async fn get(
    State(api): State<Api>,
    Query(query): Query<FirstScreenQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let authed = api.auth.authenticate(&headers, &Method::GET).await?;
    let cookie = authed
        .as_ref()
        .and_then(|authed| authed.reissue_cookie.as_deref())
        .and_then(|cookie| HeaderValue::from_str(&api.auth.session_cookie(cookie)).ok());

    let body = collect(&api, &query, authed).await;
    let mut response = events::page_response(body, accepts_gzip(&headers)).await;
    super::auth::no_store(&mut response);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
}

/// 首屏的那几样。
async fn collect(api: &Api, query: &FirstScreenQuery, authed: Option<Authed>) -> Value {
    let signed_in = authed.is_some();
    let mut body = Map::new();
    body.insert("me".into(), json!(super::auth::me_body(api, authed)));
    if signed_in && let Ok(bots) = api.state.app.bots().list().await {
        if let Some(session) = session_to_open(query, &bots)
            && let Ok(page) = events::tail_page(api, &session, None, events::TAIL).await
        {
            body.insert("events".into(), events::page_body(page, true));
        }
        body.insert("bots".into(), json!(bots));
    }
    Value::Object(body)
}

/// 浏览器打开 `/` 或 `/bots/{id}`，又登录着：带着对话画好的整页。别的情况、画不出来都是 `None`，给静态的壳。
///
/// 只认整页打开（`Sec-Fetch-Mode: navigate`）：网页自己取 `/` 看有没有新版、service worker 取来留在设备上的，要的是壳。
pub async fn page(api: &Api, path: &str, headers: &HeaderMap) -> Option<Response> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let bot = match path.strip_prefix("/bots/") {
        Some(id) if !id.is_empty() && !id.contains('/') => Some(id.to_string()),
        None if path == "/" => None,
        _ => return None,
    };
    if text("sec-fetch-mode") != Some("navigate") {
        return None;
    }
    api.web.renderer.ready().await?;
    let authed = api.auth.authenticate(headers, &Method::GET).await.ok()??;
    let cookie = authed
        .reissue_cookie
        .as_deref()
        .and_then(|cookie| HeaderValue::from_str(&api.auth.session_cookie(cookie)).ok());
    let query = FirstScreenQuery { bot, session: None };
    let screen = collect(api, &query, Some(authed)).await;
    let session = screen["events"]["session"].as_str()?;
    let bot = screen["bots"]["bots"]
        .as_array()?
        .iter()
        .find(|bot| bot["session"] == session)?["id"]
        .as_str()?;
    let html = api
        .web
        .renderer
        .render(json!({
            "path": format!("/bots/{bot}"),
            "languages": text("accept-language").unwrap_or_default(),
            "agent": text("user-agent").unwrap_or_default(),
            "screen": screen,
        }))
        .await?;
    let mut response = crate::web::html_page(html, accepts_gzip(headers)).await;
    super::auth::no_store(&mut response);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Some(response)
}

/// 点名的会话；点名的 bot 的主会话；都没有就是默认 bot 的（和网页打开 `/` 去的地方一样）。
fn session_to_open(query: &FirstScreenQuery, list: &BotListResponse) -> Option<String> {
    if let Some(session) = &query.session {
        return Some(session.clone());
    }
    let bot = match &query.bot {
        Some(id) => list.bots.iter().find(|bot| bot.id == *id),
        None => list
            .bots
            .iter()
            .find(|bot| bot.default)
            .or_else(|| list.bots.first()),
    };
    bot.map(|bot| bot.session.to_string())
}

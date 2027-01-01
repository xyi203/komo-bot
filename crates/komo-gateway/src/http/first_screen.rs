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
    let signed_in = authed.is_some();

    let mut body = Map::new();
    body.insert("me".into(), json!(super::auth::me_body(&api, authed)));
    if signed_in && let Ok(bots) = api.state.app.bots().list().await {
        if let Some(session) = session_to_open(&query, &bots)
            && let Ok(page) = events::tail_page(&api, &session, None, events::TAIL).await
        {
            body.insert("events".into(), events::page_body(page, true));
        }
        body.insert("bots".into(), json!(bots));
    }

    let mut response = events::page_response(Value::Object(body), accepts_gzip(&headers)).await;
    super::auth::no_store(&mut response);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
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

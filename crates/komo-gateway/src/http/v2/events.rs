//! `GET /v1/sessions/{id}/events`（D5 W2b，`docs/storage-durable-d5.md` §5）。
//!
//! 路径、`Accept` 分派、游标写法（`?from=` 与 `Last-Event-ID`，头优先）沿用冻结的协议：
//!
//! - 非 `text/event-stream`：一页 JSON（[`EventPage`]），`seq > from` 的前 `limit` 条；`?lean=true` 时去掉
//!   只画对话的客户端不读的大字段（[`lean`]）；
//! - `text/event-stream`：**先订阅 hub 再补读**，补读之后接直播。补读先看 feed 在内存里留的最近事件，
//!   覆盖不到才读存储（投影与 feed 同一个纯函数，见 [`feed::backfill_recent`]），直播来自 [`feed`] 推进
//!   hub 的帧。两段重叠的部分靠 seq 去重
//!   （只对原始事件，见 [`already_sent`]），所以不重不漏。
//!
//! 直播连接落后（hub 的广播缓冲溢出）时，在连接上**当场补读**落下的那一段原始事件再接着直播
//! （部分回复与状态帧丢了只是晚一点知道）。
//!
//! codemode 的子调用（`docs/codemode-bash.md` §3.5）：补读里跑完的由 `tool.result` 带着（与直播同一份），
//! 补读之后再跟一帧还在跑的那些的 `nested_calls` 快照（[`nested_view::snapshot`]），重连时的画面与
//! 一直连着的一样。

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream::{self, Stream, StreamExt};
use komo_kernel::durable::Storage;
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::protocol::http::{ErrorCode, EventPage, EventQuery};
use komo_kernel::protocol::sse::{SseEvent, SseFrame};
use komo_kernel::types::ids::{RunId, Seq, SessionId};
use komo_kernel::types::refs::ToolResultBody;
use serde_json::Value;

use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::sse::{HEARTBEAT, already_sent, cursor_from, encode_frame, heartbeat};
use crate::web::accepts_gzip;
use komo_app::chat::SessionError;
use komo_app::chat::feed::{self, nested_view};
use komo_app::durable::DurableCore;

/// 一页最多多少条（`limit` 不给时）。
const PAGE: usize = 500;

/// 打开一段对话先给最新的多少条（网页的 `EVENT_TAIL` 同值）。
pub(crate) const TAIL: usize = 100;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/sessions/{id}/events", get(stream))
        .route("/v1/sessions/{id}/events/{event}", get(one))
        .route("/v1/events/stream", get(global_stream))
}

fn failure(error: SessionError) -> ApiFailure {
    match error {
        SessionError::NotFound(what) => ApiFailure::not_found(what),
        SessionError::Invalid(message) => ApiFailure::invalid(message),
        other => ApiFailure::new(ErrorCode::Internal, other.to_string()),
    }
}

/// 补读之后的子调用快照帧：`id` 取已经交出的最大 seq，不动游标。
async fn nested_frames(storage: &dyn Storage, session: &str, last: Seq) -> Vec<SseFrame> {
    nested_view::snapshot(storage, session)
        .await
        .into_iter()
        .map(|frame| SseFrame {
            id: last,
            session: SessionId::from_raw(session),
            event: SseEvent::NestedCalls {
                run: frame.run,
                call: frame.call,
                calls: frame.calls,
            },
        })
        .collect()
}

fn frame_of(event: Event) -> SseFrame {
    SseFrame {
        id: event.seq,
        session: event.session.clone(),
        event: SseEvent::Event(Box::new(event)),
    }
}

/// `?lean=true` 的一条事件：`tool.result` 去掉 `body`（完整的模型视图，一条最多 30 KiB；1 KiB 的
/// `preview` 留着），只留 `body.result.calls`（codemode 子调用的展示视图，刷新后画子调用要它），
/// `message.assistant` 的 `provider_blocks` 只留推理块（其余与 `text` /
/// `tool_calls` 重复），推理块里也只留画得出来的 `type`、`summary`、`thinking`：`encrypted_content`、
/// `signature` 是只回传给模型的密文，压不动，在长对话里占到整段历史的约六分之一。
fn lean(event: &mut Event) {
    match &mut event.payload {
        EventPayload::ToolResult(result) => {
            result.body = result.body.take().and_then(|body| {
                let calls = body.result.get("calls")?.clone();
                Some(Box::new(ToolResultBody {
                    status: body.status,
                    result: serde_json::json!({ "calls": calls }),
                    error: None,
                    exit_code: None,
                    artifacts: Vec::new(),
                    images: Vec::new(),
                    preview: None,
                }))
            });
        }
        EventPayload::MessageAssistant(message) => {
            if let Some(Value::Array(blocks)) = &mut message.provider_blocks {
                blocks.retain(|block| {
                    matches!(
                        block.get("type").and_then(Value::as_str),
                        Some("reasoning" | "thinking")
                    )
                });
                for block in blocks.iter_mut() {
                    if let Value::Object(fields) = block {
                        fields.retain(|key, _| {
                            matches!(key.as_str(), "type" | "summary" | "thinking")
                        });
                    }
                }
            }
        }
        _ => {}
    }
}

/// lean 页里截短的预览、推理、摘要之类留多少字节（按字符边界往回退）。
const LEAN_KEEP: usize = 300;
/// lean 页里 `tool_calls[].arguments` 的字符串参数（codemode 的 `code`、bash 的 `command`）留多少字节。
const LEAN_ARG_KEEP: usize = 600;

/// 超过 `keep` 字节就截到 `keep` 以内最近的字符边界，返回原长。
fn cut(text: &mut String, keep: usize) -> Option<usize> {
    if text.len() <= keep {
        return None;
    }
    let len = text.len();
    let mut end = keep;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    Some(len)
}

/// 去掉的字段原来多长：字符串是字节数，别的是 JSON 的字节数。
fn removed_len(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        other => serde_json::to_string(other).map_or(0, |json| json.len()),
    }
}

/// `?lean=true` 再在 JSON 层瘦一遍（[`lean`] 之后）；返回 `false` 是整条不给（`tool.planned`：只画对话的
/// 客户端不读，`tool.started` / `tool.result` 有同一个 `call_id`）。`session_id` 与页上的 `session` 相同，不再逐条带。
///
/// 截短或去掉的正文记在 `data.lean_cut`：键是字段路径（`preview`、`summary`、`final_message`、
/// `tool_calls.0.arguments.code`、`provider_blocks.0.thinking`、`provider_blocks.0.summary.1.text`），值是原来的
/// 字节数。客户端展开时按需取全文：`GET /v1/sessions/{id}/events/{seq}`（[`one`]，完整事件）。
///
/// - `tool.result`：`preview` 截到 [`LEAN_KEEP`]；`stdout` / `stderr` 的引用去掉（不记，网页不读，完整事件里有）。
/// - `tool.started`：`plan_hash` / `plan_ref` 去掉（同上）。
/// - `run.completed`：`final_message`（与这一轮最后一条 `message.assistant` 的 `text` 相同）去掉。
/// - `context.compacted`：`summary` 去掉。
/// - `message.assistant`：工具调用的字符串参数截到 [`LEAN_ARG_KEEP`]，推理块的 `thinking` / `summary[].text` 同。
fn trim_json(event: &mut Value) -> bool {
    let Some(object) = event.as_object_mut() else {
        return true;
    };
    object.remove("session_id");
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if kind == "tool.planned" {
        return false;
    }
    let Some(Value::Object(data)) = object.get_mut("data") else {
        return true;
    };
    let mut cuts = serde_json::Map::new();
    let mut note = |path: String, len: usize| {
        cuts.insert(path, Value::from(len));
    };
    match kind.as_str() {
        "tool.result" => {
            data.remove("stdout");
            data.remove("stderr");
            if let Some(Value::String(preview)) = data.get_mut("preview")
                && let Some(len) = cut(preview, LEAN_KEEP)
            {
                note("preview".into(), len);
            }
        }
        "tool.started" => {
            data.remove("plan_hash");
            data.remove("plan_ref");
        }
        "run.completed" | "context.compacted" => {
            for key in ["final_message", "summary"] {
                if let Some(value) = data.remove(key) {
                    note(key.into(), removed_len(&value));
                }
            }
            data.remove("final_message_ref");
        }
        "message.assistant" => {
            if let Some(Value::Array(calls)) = data.get_mut("tool_calls") {
                for (index, call) in calls.iter_mut().enumerate() {
                    let Some(Value::Object(arguments)) = call.get_mut("arguments") else {
                        continue;
                    };
                    for (key, value) in arguments.iter_mut() {
                        if let Value::String(text) = value
                            && let Some(len) = cut(text, LEAN_ARG_KEEP)
                        {
                            note(format!("tool_calls.{index}.arguments.{key}"), len);
                        }
                    }
                }
            }
            if let Some(Value::Array(blocks)) = data.get_mut("provider_blocks") {
                for (index, block) in blocks.iter_mut().enumerate() {
                    if let Some(Value::String(text)) = block.get_mut("thinking")
                        && let Some(len) = cut(text, LEAN_ARG_KEEP)
                    {
                        note(format!("provider_blocks.{index}.thinking"), len);
                    }
                    if let Some(Value::Array(parts)) = block.get_mut("summary") {
                        for (part_index, part) in parts.iter_mut().enumerate() {
                            if let Some(Value::String(text)) = part.get_mut("text")
                                && let Some(len) = cut(text, LEAN_ARG_KEEP)
                            {
                                note(
                                    format!("provider_blocks.{index}.summary.{part_index}.text"),
                                    len,
                                );
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    if !cuts.is_empty() {
        data.insert("lean_cut".into(), Value::Object(cuts));
    }
    true
}

/// 一页按 `?lean=` 给：不要瘦身就原样，要就逐条 [`lean`] 再 [`trim_json`]。`next` 在瘦身前算好，丢掉的
/// `tool.planned` 不影响游标。
pub(crate) fn page_body(mut page: EventPage, lean_page: bool) -> Value {
    if lean_page {
        page.events.iter_mut().for_each(lean);
    }
    let mut value = serde_json::to_value(&page).unwrap_or(Value::Null);
    if lean_page && let Some(Value::Array(events)) = value.get_mut("events") {
        events.retain_mut(trim_json);
    }
    value
}

/// `GET /v1/sessions/{id}/events/{event}`：一条完整事件（不瘦身），`event` 是 seq 或 `evt-<seq>`。lean 页里截短、
/// 去掉的正文（`data.lean_cut`）展开时从这里取。没有这一条是 404。
async fn one(
    State(api): State<Api>,
    Path((id, event)): Path<(String, String)>,
) -> ApiResult<Json<Event>> {
    let seq =
        parse_seq(&event).ok_or_else(|| ApiFailure::invalid(format!("事件号不对：{event}")))?;
    let core = api.state.core()?;
    let sessions_dir = api.state.snapshot().paths.sessions_dir.clone();
    let events = feed::backfill_recent(
        core,
        &api.state.chats().state.recent,
        Some(&sessions_dir),
        &id,
        Seq(seq.0 - 1),
    )
    .await
    .map_err(failure)?;
    events
        .into_iter()
        .find(|candidate| candidate.seq == seq)
        .map(Json)
        .ok_or_else(|| ApiFailure::not_found(format!("事件 {event}")))
}

/// `123` 或 `evt-123`；0 不是事件。
fn parse_seq(event: &str) -> Option<Seq> {
    let seq: u64 = event.strip_prefix("evt-").unwrap_or(event).parse().ok()?;
    (seq > 0).then_some(Seq(seq))
}

/// `?last=` 的一页。
struct Tail {
    events: Vec<Event>,
    /// 窗口之前还有事件。
    older: bool,
    /// 窗口之前那些 `message.assistant` 的 `cost_usd` 之和；一条都没有就是 `None`。
    older_cost_usd: Option<f64>,
}

/// 按 seq 排好的整段事件里，`before` 之前（不给就是到最后）最新的 `last` 条；再往前补到窗口里每条 Run 的
/// 第一条事件（补进来的又可能碰到更早开始的 Run，补到不再变），一轮不切开，fold 出来的每一轮都是完整的。
fn tail(mut events: Vec<Event>, before: Option<Seq>, last: usize) -> Tail {
    let end = before.map_or(events.len(), |before| {
        events.partition_point(|event| event.seq < before)
    });
    events.truncate(end);
    let mut start = end.saturating_sub(last.max(1));
    loop {
        let runs: HashSet<&RunId> = events[start..]
            .iter()
            .filter_map(|event| event.run.as_ref())
            .collect();
        let first = events[..start]
            .iter()
            .position(|event| event.run.as_ref().is_some_and(|run| runs.contains(run)));
        match first {
            Some(first) => start = first,
            None => break,
        }
    }
    let costs: Vec<f64> = events[..start]
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::MessageAssistant(message) => message.cost_usd,
            _ => None,
        })
        .collect();
    Tail {
        older: start > 0,
        older_cost_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
        events: events.split_off(start),
    }
}

/// 一页 JSON 不小于这个才压：整段历史动辄几 MB（经 Tunnel / tailnet 都不压缩），小页省下的抵不过 CPU。
const GZIP_MIN: usize = 16 * 1024;

/// 一页 JSON；客户端接受 gzip 且够大就压了再给。压失败照原样给。
pub(crate) async fn page_response<T: serde::Serialize>(page: T, gzip: bool) -> Response {
    let Ok(body) = serde_json::to_vec(&page) else {
        return Json(page).into_response();
    };
    let compressed = if gzip && body.len() >= GZIP_MIN {
        let raw = body.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let mut encoder = flate2::write::GzEncoder::new(
                Vec::with_capacity(raw.len() / 3),
                flate2::Compression::fast(),
            );
            encoder.write_all(&raw).ok()?;
            encoder.finish().ok()
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::VARY, "Accept-Encoding");
    let body = match compressed {
        Some(compressed) => {
            builder = builder.header(header::CONTENT_ENCODING, "gzip");
            compressed
        }
        None => body,
    };
    builder.body(Body::from(body)).expect("JSON 响应")
}

/// 一段对话 `before` 之前最新的 `last` 条（[`tail`]）。
pub(crate) async fn tail_page(
    api: &Api,
    id: &str,
    before: Option<Seq>,
    last: usize,
) -> ApiResult<EventPage> {
    let all = feed::backfill_recent(
        api.state.core()?,
        &api.state.chats().state.recent,
        Some(&api.state.snapshot().paths.sessions_dir),
        id,
        Seq(0),
    )
    .await
    .map_err(failure)?;
    let Tail {
        events,
        older,
        older_cost_usd,
    } = tail(all, before, last);
    Ok(EventPage {
        session: SessionId::from_raw(id),
        next: events.last().map_or(Seq(0), |event| event.seq),
        events,
        more: false,
        older: Some(older),
        older_cost_usd,
    })
}

async fn stream(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let core = api.state.core()?;
    let storage = Arc::clone(&core.storage);
    let sessions_dir = api.state.snapshot().paths.sessions_dir.clone();
    let wants_stream = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/event-stream"));
    let from = cursor_from(
        headers
            .get("last-event-id")
            .and_then(|value| value.to_str().ok()),
        query.from,
    );

    if !wants_stream && let Some(last) = query.last {
        let page = tail_page(&api, &id, query.before, last as usize).await?;
        let body = page_body(page, query.lean == Some(true));
        return Ok(page_response(body, accepts_gzip(&headers)).await);
    }

    if !wants_stream {
        let limit = query
            .limit
            .filter(|limit| *limit > 0)
            .map_or(PAGE, |limit| limit as usize);
        let mut events = feed::backfill_recent(
            core,
            &api.state.chats().state.recent,
            Some(&sessions_dir),
            &id,
            from,
        )
        .await
        .map_err(failure)?;
        let more = events.len() > limit;
        events.truncate(limit);
        let next = events.last().map_or(from, |event| event.seq);
        let page = EventPage {
            session: SessionId::from_raw(id),
            events,
            next,
            more,
            older: None,
            older_cost_usd: None,
        };
        let body = page_body(page, query.lean == Some(true));
        return Ok(page_response(body, accepts_gzip(&headers)).await);
    }

    // **先订阅再补读**：中间新推进来的帧才不会掉在两者之间。
    let session = SessionId::from_raw(id.clone());
    let live = api.state.hub.subscribe(&session);
    // 记一笔"有人在看"（介入的周期兜底靠它）；守卫跟着响应体走，连接断了自动减一。
    let watching = api.state.hub.watch(&session);
    let mut history: VecDeque<SseFrame> = feed::backfill_recent(
        core,
        &api.state.chats().state.recent,
        Some(&sessions_dir),
        &id,
        from,
    )
    .await
    .map_err(failure)?
    .into_iter()
    .map(frame_of)
    .collect();
    let last = history.back().map_or(from, |frame| frame.id);
    history.extend(nested_frames(&*storage, &id, last).await);

    let stream = frames(
        Arc::clone(core),
        Arc::clone(&api.state.chats().state.recent),
        sessions_dir,
        id,
        history,
        live,
        from,
    );
    let body = Body::from_stream(stream.map(move |item| {
        let _ = &watching;
        item
    }));
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(body)
        .expect("SSE 响应"))
}

/// `?from=`：全局流的游标（`Last-Event-ID` 头优先）。
#[derive(serde::Deserialize, Default)]
struct GlobalQuery {
    #[serde(default)]
    from: u64,
}

/// `GET /v1/events/stream`：全局事件流（[`crate::sse::global`]）。`text/event-stream` 才是流；别的 `Accept`
/// 回一份 `{"head": 最新号}`，网页拿它探 Gateway 有没有这条流（老 Gateway 是 404）。
async fn global_stream(
    State(api): State<Api>,
    Query(query): Query<GlobalQuery>,
    headers: HeaderMap,
) -> Response {
    let hub = Arc::clone(&api.state.hub);
    let wants_stream = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/event-stream"));
    if !wants_stream {
        return Json(serde_json::json!({ "head": hub.global.head() })).into_response();
    }
    let from = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(query.from);
    let (backlog, live) = hub.global.subscribe(from);
    let queue: VecDeque<_> = backlog.into();
    let body = stream::unfold(
        (queue, live, hub),
        |(mut queue, mut live, hub)| async move {
            loop {
                if let Some(frame) = queue.pop_front() {
                    return Some((
                        Ok::<_, Infallible>(crate::sse::global::encode(&frame)),
                        (queue, live, hub),
                    ));
                }
                let tick = tokio::time::sleep(HEARTBEAT);
                tokio::pin!(tick);
                tokio::select! {
                    frame = live.recv() => match frame {
                        Ok(frame) => queue.push_back(frame),
                        // 落后了：中间丢了几帧，让客户端全部重取
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            queue.push_back(crate::sse::global::resync(hub.global.head()));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    () = &mut tick => return Some((Ok(heartbeat()), (queue, live, hub))),
                }
            }
        },
    );
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(body))
        .expect("SSE 响应")
}

struct State_ {
    core: Arc<DurableCore>,
    recent: Arc<komo_app::chat::feed::RecentEvents>,
    sessions_dir: std::path::PathBuf,
    session: String,
    live: tokio::sync::broadcast::Receiver<SseFrame>,
    /// 还没交给客户端的帧（补读的历史，或落后之后补上的那一段）。
    queue: VecDeque<SseFrame>,
    /// 已经交给客户端的最大 seq。
    last: Seq,
}

/// 历史 → 直播 → 心跳。
fn frames(
    core: Arc<DurableCore>,
    recent: Arc<komo_app::chat::feed::RecentEvents>,
    sessions_dir: std::path::PathBuf,
    session: String,
    history: VecDeque<SseFrame>,
    live: tokio::sync::broadcast::Receiver<SseFrame>,
    from: Seq,
) -> impl Stream<Item = Result<String, Infallible>> {
    let state = State_ {
        core,
        recent,
        sessions_dir,
        session,
        live,
        queue: history,
        last: from,
    };
    stream::unfold(state, |mut state| async move {
        loop {
            if let Some(frame) = state.queue.pop_front() {
                state.last = state.last.max(frame.id);
                return Some((Ok(encode_frame(&frame)), state));
            }
            let tick = tokio::time::sleep(HEARTBEAT);
            tokio::pin!(tick);
            tokio::select! {
                frame = state.live.recv() => match frame {
                    Ok(frame) => {
                        if already_sent(&frame, state.last) {
                            continue;
                        }
                        state.last = state.last.max(frame.id);
                        return Some((Ok(encode_frame(&frame)), state));
                    }
                    // 落后了：当场把落下的原始事件从存储补上，再接着直播。
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let dir = Some(state.sessions_dir.as_path());
                        match feed::backfill_recent(
                            &state.core,
                            &state.recent,
                            dir,
                            &state.session,
                            state.last,
                        )
                            .await
                        {
                            Ok(events) => {
                                state.queue.extend(events.into_iter().map(frame_of));
                                let last = state.queue.back().map_or(state.last, |frame| frame.id);
                                let snapshot =
                                    nested_frames(&*state.core.storage, &state.session, last).await;
                                state.queue.extend(snapshot);
                            }
                            Err(error) => {
                                tracing::warn!(session = %state.session, %error, "落后之后补读失败");
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                },
                () = &mut tick => return Some((Ok(heartbeat()), state)),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, data: &str) -> Event {
        Event::from_line(&format!(
            r#"{{"v":1,"seq":1,"event_id":"evt-1","session_id":"sess-1","run_id":"run-1","at":"2026-09-15T08:00:02Z","type":"{kind}","data":{data}}}"#
        ))
        .unwrap()
    }

    /// trim_json 只看 JSON：直接拼一条（不经 Event 解析，省得写全每种负载的必填字段）。
    fn trimmed(kind: &str, data: &str) -> Option<Value> {
        let mut value = serde_json::json!({
            "v": 1, "seq": 1, "event_id": "evt-1", "session_id": "sess-1", "run_id": "run-1",
            "at": "2026-09-15T08:00:02Z", "type": kind,
            "data": serde_json::from_str::<Value>(data).unwrap(),
        });
        trim_json(&mut value).then_some(value)
    }

    #[test]
    fn trim_cuts_a_long_preview_on_a_char_boundary_and_records_its_length() {
        let preview = "预".repeat(200); // 600 字节，LEAN_KEEP 落在一个字的中间
        let value = trimmed(
            "tool.result",
            &format!(
                r#"{{"call_id":"call-7","attempt_id":"attempt-1","status":"completed","output_ref":{{"path":"p","size":1,"hash":"h"}},"preview":"{preview}","stdout":{{"path":"s","size":1,"hash":"h"}}}}"#
            ),
        )
        .unwrap();
        assert!(value.get("session_id").is_none());
        let data = &value["data"];
        let kept = data["preview"].as_str().unwrap();
        assert_eq!(kept, "预".repeat(100));
        assert_eq!(data["lean_cut"]["preview"], 600);
        assert!(data.get("stdout").is_none());
        assert_eq!(data["call_id"], "call-7");
    }

    #[test]
    fn trim_leaves_a_short_preview_alone_without_a_mark() {
        let value = trimmed(
            "tool.result",
            r#"{"call_id":"call-7","attempt_id":"attempt-1","status":"completed","output_ref":{"path":"p","size":1,"hash":"h"},"preview":"短"}"#,
        )
        .unwrap();
        assert_eq!(value["data"]["preview"], "短");
        assert!(value["data"].get("lean_cut").is_none());
    }

    #[test]
    fn trim_drops_the_final_message_and_the_compaction_summary_but_keeps_their_lengths() {
        let done = trimmed(
            "run.completed",
            r#"{"final_message":"最后一句","rounds":3}"#,
        )
        .unwrap();
        assert!(done["data"].get("final_message").is_none());
        assert_eq!(done["data"]["lean_cut"]["final_message"], "最后一句".len());
        assert_eq!(done["data"]["rounds"], 3);
        let compacted = trimmed(
            "context.compacted",
            r#"{"outcome":"compacted","summary":"摘要正文"}"#,
        )
        .unwrap();
        assert!(compacted["data"].get("summary").is_none());
        assert_eq!(compacted["data"]["lean_cut"]["summary"], "摘要正文".len());
        assert_eq!(compacted["data"]["outcome"], "compacted");
    }

    #[test]
    fn trim_cuts_long_tool_arguments_and_reasoning_and_says_where() {
        let code = "x".repeat(1000);
        let thinking = "想".repeat(400);
        let value = trimmed(
            "message.assistant",
            &format!(
                r#"{{"round":1,"text":"答","tool_calls":[{{"call_id":"c1","name":"codemode","arguments":{{"description":"做事","code":"{code}"}}}}],"provider_blocks":[{{"type":"thinking","thinking":"{thinking}"}},{{"type":"reasoning","summary":[{{"text":"短"}},{{"text":"{code}"}}]}}]}}"#
            ),
        )
        .unwrap();
        let data = &value["data"];
        let arguments = &data["tool_calls"][0]["arguments"];
        assert_eq!(arguments["description"], "做事");
        assert_eq!(arguments["code"].as_str().unwrap().len(), LEAN_ARG_KEEP);
        let cuts = &data["lean_cut"];
        assert_eq!(cuts["tool_calls.0.arguments.code"], 1000);
        assert_eq!(cuts["provider_blocks.0.thinking"], 1200);
        assert_eq!(cuts["provider_blocks.1.summary.1.text"], 1000);
        assert!(cuts.get("provider_blocks.1.summary.0.text").is_none());
        assert_eq!(data["text"], "答");
    }

    #[test]
    fn trim_drops_tool_planned_and_the_plan_fields_of_tool_started() {
        assert!(trimmed("tool.planned", r#"{"call_id":"c1","plan_hash":"h"}"#).is_none());
        let started = trimmed(
            "tool.started",
            r#"{"call_id":"c1","attempt_id":"attempt-1","plan_hash":"h","plan_ref":"evt-1"}"#,
        )
        .unwrap();
        assert!(started["data"].get("plan_hash").is_none());
        assert!(started["data"].get("plan_ref").is_none());
        assert_eq!(started["data"]["call_id"], "c1");
    }

    #[test]
    fn a_lean_page_keeps_its_cursor_and_a_full_page_is_untouched() {
        let mut page = page_of(2);
        page.events
            .push(event("tool.planned", r#"{"call_id":"c1","plan_hash":"h"}"#));
        page.next = Seq(9);
        let full = page_body(page.clone(), false);
        assert_eq!(full, serde_json::to_value(&page).unwrap());
        let lean_page = page_body(page, true);
        assert_eq!(lean_page["next"], 9);
        assert_eq!(lean_page["events"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn an_event_is_named_by_its_seq_or_its_event_id() {
        assert_eq!(parse_seq("42"), Some(Seq(42)));
        assert_eq!(parse_seq("evt-42"), Some(Seq(42)));
        assert_eq!(parse_seq("0"), None);
        assert_eq!(parse_seq("evt-x"), None);
    }

    #[test]
    fn lean_drops_the_tool_result_body_and_keeps_the_preview() {
        let mut event = event(
            "tool.result",
            r#"{"body":{"status":"completed","result":null,"preview":"全文"},"call_id":"call-7","attempt_id":"attempt-1","status":"completed","output_ref":{"path":"tool-output/run-1/call-7/attempt-1/output.json","size":12,"hash":"deadbeef"},"preview":"预览"}"#,
        );
        lean(&mut event);
        let EventPayload::ToolResult(result) = &event.payload else {
            panic!()
        };
        assert!(result.body.is_none());
        assert_eq!(result.preview.as_deref(), Some("预览"));
    }

    #[test]
    fn lean_keeps_the_nested_calls_of_a_codemode_result_and_nothing_else_of_the_body() {
        let mut event = event(
            "tool.result",
            r#"{"body":{"status":"completed","result":{"calls":[{"id":"c1","tool":"bash","args":{"command":"ls"},"state":"completed"}],"text":"很长的输出"},"preview":"全文"},"call_id":"call-7","attempt_id":"attempt-1","status":"completed","output_ref":{"path":"tool-output/run-1/call-7/attempt-1/output.json","size":12,"hash":"deadbeef"},"preview":"预览"}"#,
        );
        lean(&mut event);
        let EventPayload::ToolResult(result) = &event.payload else {
            panic!()
        };
        let body = result.body.as_ref().expect("子调用留着");
        assert_eq!(body.result["calls"][0]["tool"], "bash");
        assert!(body.result.get("text").is_none(), "{:?}", body.result);
        assert!(body.preview.is_none());
        assert_eq!(result.preview.as_deref(), Some("预览"));
    }

    #[test]
    fn lean_keeps_only_the_reasoning_blocks_of_an_assistant_message() {
        let mut event = event(
            "message.assistant",
            r#"{"round":3,"text":"答","provider_blocks":[{"type":"reasoning","id":"rs_1","summary":[{"text":"想"}],"encrypted_content":"gAAAA"},{"type":"message","content":[{"text":"答"}]},{"type":"thinking","thinking":"想","signature":"EqQB"},{"type":"function_call","arguments":"{}"}]}"#,
        );
        lean(&mut event);
        let EventPayload::MessageAssistant(message) = &event.payload else {
            panic!()
        };
        let kinds: Vec<_> = message
            .provider_blocks
            .as_ref()
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["reasoning", "thinking"]);
        assert_eq!(message.text.as_deref(), Some("答"));
        let blocks = message.provider_blocks.as_ref().unwrap();
        assert_eq!(
            blocks[0],
            serde_json::json!({"type": "reasoning", "summary": [{"text": "想"}]})
        );
        assert_eq!(
            blocks[1],
            serde_json::json!({"type": "thinking", "thinking": "想"})
        );
    }

    /// `(seq, run)` 一串用户消息；`run` 为空就是不挂 Run 的。
    fn history(rows: &[(u64, &str)]) -> Vec<Event> {
        rows.iter()
            .map(|(seq, run)| {
                let run = if run.is_empty() {
                    String::new()
                } else {
                    format!(r#""run_id":"{run}","#)
                };
                Event::from_line(&format!(
                    r#"{{"v":1,"seq":{seq},"event_id":"evt-{seq}","session_id":"sess-1",{run}"at":"2026-09-15T08:00:02Z","type":"message.user","data":{{"text":"话"}}}}"#
                ))
                .unwrap()
            })
            .collect()
    }

    fn seqs(tail: &Tail) -> Vec<u64> {
        tail.events.iter().map(|event| event.seq.0).collect()
    }

    #[test]
    fn the_tail_starts_at_the_first_event_of_every_run_it_touches() {
        let events = history(&[
            (1, "r1"),
            (2, "r1"),
            (3, "r1"),
            (4, "r2"),
            (5, "r2"),
            (6, "r2"),
        ]);
        let window = tail(events, None, 2);
        assert_eq!(seqs(&window), [4, 5, 6]);
        assert!(window.older);
        assert_eq!(window.older_cost_usd, None);
    }

    #[test]
    fn an_interleaved_run_pulls_the_tail_back_to_its_own_start() {
        // r2 排队时 r1 还在跑，r1 的收尾落在 r2 中间：补到 r2 的开头又碰到 r1，再补到 r1 的开头
        let events = history(&[(1, "r1"), (2, "r1"), (3, "r2"), (4, "r1"), (5, "r2")]);
        let window = tail(events, None, 1);
        assert_eq!(seqs(&window), [1, 2, 3, 4, 5]);
        assert!(!window.older);
    }

    #[test]
    fn before_takes_the_newest_events_older_than_the_cursor() {
        let events = history(&[(1, "r1"), (2, "r1"), (3, ""), (4, "r2"), (5, "r2")]);
        let window = tail(events, Some(Seq(4)), 1);
        assert_eq!(seqs(&window), [3]);
        assert!(window.older);
        let events = history(&[(1, "r1"), (2, "r1"), (3, ""), (4, "r2")]);
        let window = tail(events, Some(Seq(3)), 5);
        assert_eq!(seqs(&window), [1, 2]);
        assert!(!window.older);
    }

    #[test]
    fn the_cost_of_the_events_before_the_tail_is_summed() {
        let mut events = history(&[(3, "r2"), (4, "r2")]);
        let costs = [(1, 0.25), (2, 0.5)].map(|(seq, cost)| {
            Event::from_line(&format!(
                r#"{{"v":1,"seq":{seq},"event_id":"evt-{seq}","session_id":"sess-1","run_id":"r1","at":"2026-09-15T08:00:02Z","type":"message.assistant","data":{{"round":1,"text":"答","cost_usd":{cost}}}}}"#
            ))
            .unwrap()
        });
        events.splice(0..0, costs);
        let window = tail(events, None, 2);
        assert_eq!(seqs(&window), [3, 4]);
        assert_eq!(window.older_cost_usd, Some(0.75));
    }

    fn page_of(count: usize) -> EventPage {
        let events: Vec<Event> = (0..count)
            .map(|_| {
                event(
                    "message.user",
                    r#"{"text":"一段不算短的话，重复很多次之后压缩效果明显"}"#,
                )
            })
            .collect();
        EventPage {
            session: SessionId::from_raw("sess-1"),
            next: Seq(1),
            more: false,
            older: None,
            older_cost_usd: None,
            events,
        }
    }

    async fn body_of(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn a_big_page_is_gzipped_when_the_client_accepts_it() {
        let page = page_of(500);
        let plain = serde_json::to_vec(&page).unwrap();
        let response = page_response(page, true).await;
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        let compressed = body_of(response).await;
        assert!(
            compressed.len() < plain.len() / 4,
            "{} vs {}",
            compressed.len(),
            plain.len()
        );
        let mut decoded = Vec::new();
        std::io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(&compressed[..]),
            &mut decoded,
        )
        .unwrap();
        assert_eq!(decoded, plain);
    }

    #[tokio::test]
    async fn a_small_page_or_a_client_without_gzip_gets_plain_json() {
        for (page, gzip) in [(page_of(2), true), (page_of(500), false)] {
            let plain = serde_json::to_vec(&page).unwrap();
            let response = page_response(page, gzip).await;
            assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
            assert_eq!(body_of(response).await, plain);
        }
    }
}

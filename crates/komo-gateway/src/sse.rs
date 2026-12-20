//! HTTP SSE 协议编码与游标解析；纯内存广播已迁入 `crate::app::events`。
//!
//! 心跳 15 秒一次，只为让代理不掐连接。

use komo_kernel::protocol::sse::{SseEvent, SseFrame};
use komo_kernel::types::ids::Seq;

/// 过渡期重导纯内存广播类型，减少非目标调用点改动。
pub use crate::app::events::{EventHub, SharedHub, Viewer};

/// 心跳间隔。
pub const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(15);

/// 一帧渲染成 SSE 的三行（`id:` / `event:` / `data:`）。
///
/// `id` 就是 Session 内的 seq，客户端断线后把它作为 `Last-Event-ID` 交回来。
pub fn encode_frame(frame: &SseFrame) -> String {
    let name = event_name(&frame.event);
    let payload = serde_json::to_string(frame).unwrap_or_else(|_| "null".to_string());
    format!("id: {}\nevent: {}\ndata: {}\n\n", frame.id, name, payload)
}

/// `event:` 那一行用的名字：就是 [`SseEvent`] 的 serde 标签，只给人（`curl`）看，
/// 不参与解析。
fn event_name(event: &SseEvent) -> String {
    match serde_json::to_value(event) {
        Ok(serde_json::Value::Object(mut map)) => map
            .remove("event")
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "message".to_string()),
        _ => "message".to_string(),
    }
}

/// 心跳（不带 `id:`——它不是一个游标位置）。
pub fn heartbeat() -> String {
    ": keep-alive\n\n".to_string()
}

/// `Last-Event-ID` 头与 `?from=` 两种游标，都认。头优先——重连时它更新。
pub fn cursor_from(last_event_id: Option<&str>, from: Seq) -> Seq {
    last_event_id
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(Seq)
        .unwrap_or(from)
}

/// 直播里的这一帧是不是补读已经给过的（`last` 是已经交给客户端的最大 seq）。
///
/// 只有原始 [`SseEvent::Event`] 按号去重：补读只发这一种，而派生帧（`run_status` /
/// `assistant_delta`）与源事件同号、一帧都没被补读过，按号丢会让它们永远到不了客户端。
pub fn already_sent(frame: &SseFrame, last: Seq) -> bool {
    frame.id <= last && matches!(frame.event, SseEvent::Event(_))
}

pub mod global;

#[cfg(test)]
mod props;

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::events::{Event, EventPayload, RunCompleted};
    use komo_kernel::types::ids::{EventId, RunId, SessionId};
    use komo_kernel::types::status::RunState;

    fn completed(seq: u64) -> Event {
        Event {
            v: 1,
            seq: Seq(seq),
            event_id: EventId::from_raw(format!("evt-{seq}")),
            session: SessionId::from_raw("sess-1"),
            run: Some(RunId::from_raw("run-1")),
            ts: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            payload: EventPayload::RunCompleted(RunCompleted {
                final_message: Some("好了".into()),
                final_message_ref: None,
                rounds: 1,
            }),
        }
    }

    #[test]
    fn a_frame_encodes_its_cursor_as_the_sse_id() {
        let text = encode_frame(&SseFrame {
            id: Seq(43),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::RunStatus {
                run: RunId::from_raw("run-1"),
                state: RunState::Running,
            },
        });
        assert!(
            text.starts_with("id: 43\nevent: run_status\ndata: {"),
            "{text}"
        );
        assert!(text.ends_with("\n\n"));
    }

    #[test]
    fn the_data_line_round_trips_through_the_client_s_type() {
        let frames = [
            SseFrame {
                id: Seq(7),
                session: SessionId::from_raw("sess-1"),
                event: SseEvent::Event(Box::new(completed(7))),
            },
            SseFrame {
                id: Seq(8),
                session: SessionId::from_raw("sess-1"),
                event: SseEvent::RunStatus {
                    run: RunId::from_raw("run-1"),
                    state: RunState::Completed,
                },
            },
            SseFrame {
                id: Seq(9),
                session: SessionId::from_raw("sess-1"),
                event: SseEvent::Heartbeat,
            },
        ];
        for frame in &frames {
            let text = encode_frame(frame);
            let data = text
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .unwrap_or_else(|| panic!("这一帧没有 data 行：{text}"));
            let parsed: SseFrame = serde_json::from_str(data)
                .unwrap_or_else(|error| panic!("客户端解不开这一帧：{error}\n{text}"));
            assert_eq!(&parsed, frame);
        }
    }

    #[test]
    fn only_raw_events_are_deduped_against_the_backfill() {
        let event = SseFrame {
            id: Seq(7),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::Event(Box::new(completed(7))),
        };
        let status = SseFrame {
            id: Seq(7),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::RunStatus {
                run: RunId::from_raw("run-1"),
                state: RunState::Completed,
            },
        };
        assert!(already_sent(&event, Seq(7)));
        assert!(!already_sent(&event, Seq(6)));
        assert!(!already_sent(&status, Seq(7)), "派生帧不按号去重");
    }

    #[test]
    fn last_event_id_beats_the_query_cursor() {
        assert_eq!(cursor_from(Some("41"), Seq(3)), Seq(41));
        assert_eq!(cursor_from(None, Seq(3)), Seq(3));
        assert_eq!(
            cursor_from(Some("垃圾"), Seq(3)),
            Seq(3),
            "读不懂就用 ?from="
        );
    }
}

//! SSE 的线格式（§13.1）。
//!
//! 「SSE 事件带 Session 内递增序号，断线后按游标补读。JSONL 事件是内容补读来源，
//! state.db 索引负责定位，内存通知仅提示有新数据。」——所以每一帧都带 Session 内的
//! seq 当 SSE 的 `id:`，客户端断线后把它作为 `Last-Event-ID` / `?from=` 交回来，服务
//! 端从 JSONL 补读。**内存通知丢了不会丢数据**，它只是让客户端早一点知道。

use serde::{Deserialize, Serialize};

use crate::events::Event;
use crate::protocol::nested::NestedCallView;
use crate::types::ids::{RunId, Seq, SessionId, ToolCallId};
use crate::types::status::RunState;

/// 一帧 SSE。`id` 就是 Session 内的 seq——游标和序号是同一个数，不再发明第二套。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SseFrame {
    /// SSE 的 `id:`。
    pub id: Seq,
    pub session: SessionId,
    #[serde(flatten)]
    pub event: SseEvent,
}

/// SSE 的 `event:` 与它的负载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum SseEvent {
    /// 一条已经同步且索引完成的 JSONL 事件（§8.8）。
    Event(#[cfg_attr(feature = "ts", ts(type = "import('./WireEvent').WireEvent"))] Box<Event>),
    /// 模型正在打字。
    ///
    /// **只在 SSE 上，永不进 JSONL。**§8.3：「工具输出先独立持久化，再一次提交对应结果
    /// 事件，**不按流式 token 写 JSONL**」，而 §6 的账本单位是"一次完整的 assistant
    /// 回复 + 该轮全部调用计划，一个逻辑事件"。把增量写进日志会得到一份按 token 切碎的
    /// 历史，恢复时拼不回一轮完整的调用；更要紧的是「未完成的流式模型输出没有执行
    /// 权限」——一个能被回放的增量事件正好模糊了这条线。
    ///
    /// 所以它是纯粹的界面提示：TUI 拿它做打字机效果，丢了不影响任何东西，一轮结束时
    /// `message.assistant` 会把完整回复正式送到。
    ///
    /// `text` 是回复正文的增量，`thinking` 是同一轮推理（思考）的增量（provider 给的推理摘要或
    /// thinking 块拼起来的文字）；一帧里两者可能只有一个非空。旧客户端不认 `thinking` 就当没有。
    AssistantDelta {
        run: RunId,
        round: u32,
        text: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        thinking: String,
    },
    /// Run 的状态变了。派生自事件，给不想自己 fold 的客户端。
    RunStatus { run: RunId, state: RunState },
    /// 一次还在跑的 codemode 调用里子调用的当前全貌（`call` 是外层调用）。
    ///
    /// 与 `AssistantDelta` 一样**只在 SSE 上**：来自 `komo.live.nestedTools` 与 `komo.nested`，
    /// 外层 `tool.result` 到了以后由它 `body.result.calls`（[`crate::protocol::nested`]）取代。
    /// 每帧是整份快照，不是增量：丢一帧、重连后再来一帧都只是晚一点看到。
    NestedCalls {
        run: RunId,
        call: ToolCallId,
        #[cfg_attr(feature = "ts", ts(type = "Array<unknown>"))]
        calls: Vec<NestedCallView>,
    },
    /// 心跳。只为让代理不掐连接，不带任何状态。
    Heartbeat,
}

/// 全局事件流（`GET /v1/events/stream`）的一帧：跨会话、只说「什么变了」，不带正文。
///
/// 网页靠它让对应的清单（会话、bot、对话、worker、监听、定时、事项）失效重取，替掉按时轮询。
/// `id` 是全局单调递增的游标（与会话 seq 无关），断线后作为 `Last-Event-ID` / `?from=` 交回来；
/// Gateway 只在内存里留最近一段，游标落在那一段之外（太旧、或 Gateway 重启过）就先给一帧 [`GlobalChange::Resync`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GlobalFrame {
    /// SSE 的 `id:`。
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: u64,
    #[serde(flatten)]
    pub change: GlobalChange,
}

/// 全局事件流里变了的是什么（`kind` 是 SSE 的 `event:`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GlobalChange {
    /// 某个会话里一条 Run 的状态变了（派出的 worker 开跑、交回，定时运行，都是这一种）。
    Run {
        session: SessionId,
        run: RunId,
        state: RunState,
    },
    /// 某个会话里多了一句不属于 Run 进展的话（用户的话、投进来的话、`host.note`）：最后一句与未读变了。
    Talk {
        session: SessionId,
        /// 事件的 `type`。
        #[serde(rename = "type")]
        event_type: String,
    },
    /// worker（任务）清单有变：派出、状态变化、交回、归档。`changed` 是变了的会话 id。
    Workers { changed: Vec<String> },
    /// 监听清单有变：挂上、结束、停下。`changed` 是变了的短号。
    Monitors { changed: Vec<String> },
    /// 定时清单有变：建、删、改、跑过一次。`changed` 是变了的定时 id。
    Automations { changed: Vec<String> },
    /// 事项（目标与领域）有变。`changed` 是变了的事项 id。
    Items { changed: Vec<String> },
    /// 游标续不上（太旧，或 Gateway 重启过）：客户端把这些清单全部重取一遍。
    Resync,
}

/// 客户端的订阅游标。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// 已经收到的最后一个 seq。服务端从它**之后**补读。
    pub after: Seq,
}

impl Cursor {
    pub fn after(seq: Seq) -> Self {
        Cursor { after: seq }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_carries_its_cursor_as_its_id() {
        let frame = SseFrame {
            id: Seq(43),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::RunStatus {
                run: RunId::from_raw("run-1"),
                state: RunState::Running,
            },
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(text.contains(r#""event":"run_status""#), "{text}");
        assert_eq!(serde_json::from_str::<SseFrame>(&text).unwrap(), frame);
    }

    #[test]
    fn an_assistant_delta_is_an_sse_only_shape() {
        let frame = SseFrame {
            id: Seq(0),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::AssistantDelta {
                run: RunId::from_raw("run-1"),
                round: 1,
                text: "我算".into(),
                thinking: String::new(),
            },
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(text.contains(r#""event":"assistant_delta""#), "{text}");
        assert_eq!(serde_json::from_str::<SseFrame>(&text).unwrap(), frame);

        // 它在事件词汇里没有对应的 `type`：JSONL 那边读到只会是 Unknown。
        let as_log_line = r#"{"v":1,"seq":1,"event_id":"e","session_id":"s","at":"2026-09-15T08:00:00Z","type":"assistant_delta","data":{}}"#;
        let event = crate::events::Event::from_line(as_log_line).unwrap();
        assert!(
            event.payload.is_unknown(),
            "增量不是一个日志事件，账本里没有它的位置"
        );
    }

    #[test]
    fn nested_calls_are_an_sse_only_snapshot_of_one_outer_call() {
        use crate::types::status::ToolCallState;
        let frame = SseFrame {
            id: Seq(7),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::NestedCalls {
                run: RunId::from_raw("run-1"),
                call: ToolCallId::from_raw("m1"),
                calls: vec![NestedCallView {
                    id: "c1".into(),
                    tool: "read".into(),
                    args: serde_json::json!({ "path": "a" }),
                    state: ToolCallState::Started,
                    elapsed_ms: None,
                    error: None,
                    output: None,
                }],
            },
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(text.contains(r#""event":"nested_calls""#), "{text}");
        assert!(!text.contains("elapsed_ms"), "{text}");
        assert_eq!(serde_json::from_str::<SseFrame>(&text).unwrap(), frame);
    }

    #[test]
    fn a_heartbeat_carries_nothing() {
        let frame = SseFrame {
            id: Seq(0),
            session: SessionId::from_raw("sess-1"),
            event: SseEvent::Heartbeat,
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(!text.contains("\"data\""), "{text}");
    }
}

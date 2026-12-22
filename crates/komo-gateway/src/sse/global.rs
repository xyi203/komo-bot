//! 全局事件流的 HTTP SSE 编码；纯内存广播在 `komo_app::events::global`，清单探测循环在
//! `komo_app::runtime::background::global_watch`。

use komo_kernel::protocol::sse::GlobalFrame;

pub use komo_app::events::global::{GlobalHub, RING, change_of, resync};
pub use komo_app::runtime::background::global_watch::{
    PROBE_EVERY, Probe, Snapshot, diff, probe_once, snapshot, watch,
};

/// 一帧渲染成 SSE（`event:` 是 `kind`）。
pub fn encode(frame: &GlobalFrame) -> String {
    let payload = serde_json::to_string(frame).unwrap_or_else(|_| "null".to_string());
    let kind = serde_json::to_value(&frame.change)
        .ok()
        .and_then(|value| {
            value
                .get("kind")
                .and_then(|kind| kind.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| "message".to_string());
    format!("id: {}\nevent: {kind}\ndata: {payload}\n\n", frame.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::protocol::sse::GlobalChange;

    #[test]
    fn encodes_global_frame_as_sse_with_kind_as_event_name() {
        let frame = GlobalFrame {
            id: 42,
            change: GlobalChange::Jobs {
                changed: vec!["ab12".into()],
            },
        };
        let text = encode(&frame);
        assert!(text.starts_with("id: 42\nevent: jobs\n"), "{text}");
        assert!(text.contains(r#""kind":"jobs""#), "{text}");
    }
}

//! 全局事件流的 HTTP SSE 编码；纯内存广播与探测循环已迁入 `crate::app::events::global`。

use komo_kernel::protocol::sse::GlobalFrame;

pub use crate::app::events::global::{
    GlobalHub, PROBE_EVERY, Probe, RING, Snapshot, change_of, diff, probe_once, resync, snapshot,
    watch,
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

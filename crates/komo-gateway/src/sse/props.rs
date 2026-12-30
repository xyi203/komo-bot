//! 历史修复的属性测试（Gateway 的 SSE 线格式），见 `docs/regression-properties.md`。

use komo_kernel::protocol::sse::{SseEvent, SseFrame};
use komo_kernel::types::ids::{RunId, Seq, SessionId};
use komo_kernel::types::status::RunState;
use proptest::prelude::*;

use super::encode_frame;

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            3 => "[a-z0-9 ]{0,6}",
            3 => "[一-龥，。]{0,4}",
            1 => "[😀-🙏]{0,2}",
            1 => prop::sample::select(vec!["\n", "\r\n", "\n\n", "data: x", "id: 9", ":", "\"", "\\"])
                .prop_map(str::to_owned),
        ],
        0..6,
    )
    .prop_map(|parts| parts.concat())
}

fn state() -> impl Strategy<Value = RunState> {
    prop::sample::select(vec![
        RunState::Accepted,
        RunState::Queued,
        RunState::Running,
        RunState::Waiting,
        RunState::Completed,
        RunState::Failed,
        RunState::Cancelled,
        RunState::Abandoned,
    ])
}

fn event() -> impl Strategy<Value = SseEvent> {
    prop_oneof![
        ("[a-z0-9-]{1,8}", any::<u32>(), text(), text()).prop_map(
            |(run, round, text, thinking)| {
                SseEvent::AssistantDelta {
                    run: RunId::from_raw(run),
                    round,
                    text,
                    thinking,
                }
            }
        ),
        ("[a-z0-9-]{1,8}", state()).prop_map(|(run, state)| SseEvent::RunStatus {
            run: RunId::from_raw(run),
            state
        }),
        Just(SseEvent::Heartbeat),
    ]
}

fn frame() -> impl Strategy<Value = SseFrame> {
    (any::<u64>(), "[a-z0-9-]{1,8}", event()).prop_map(|(id, session, event)| SseFrame {
        id: Seq(id),
        session: SessionId::from_raw(session),
        event,
    })
}

/// 按 SSE 规范读回来：空行分帧，`data:` 是整个 `SseFrame`。
fn read(wire: &str) -> Vec<SseFrame> {
    wire.split_terminator("\n\n")
        .map(|block| {
            let data: Vec<&str> = block
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .collect();
            serde_json::from_str(&data.join("\n")).expect("data 是整个 SseFrame")
        })
        .collect()
}

proptest! {
    /// f215fcff：Gateway 的 `data:` 只写了事件负载，客户端却按整个 `SseFrame` 解，每一帧都解不开。
    /// 性质：任意一串帧经 `encode_frame` 写出再按 SSE 规范读，正是原来那串帧，一帧不少、一帧不多。
    #[test]
    fn every_encoded_frame_reads_back(frames in prop::collection::vec(frame(), 0..6)) {
        let wire: String = frames.iter().map(encode_frame).collect();
        prop_assert_eq!(read(&wire), frames);
    }
}

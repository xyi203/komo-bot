//! 历史修复的属性测试（Gateway 的 SSE 线格式），见 `docs/regression-properties.md`。

use komo_client::sse::{FrameParser, SseMessage};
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

fn split<'a>(bytes: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
    let mut points: Vec<usize> = cuts.iter().map(|cut| cut % (bytes.len() + 1)).collect();
    points.sort_unstable();
    let mut chunks = Vec::new();
    let mut from = 0;
    for point in points {
        chunks.push(&bytes[from..point]);
        from = point;
    }
    chunks.push(&bytes[from..]);
    chunks
}

proptest! {
    /// f215fcff：Gateway 的 `data:` 只写了事件负载，客户端却按整个 `SseFrame` 解，每一帧都
    /// 解不开、全部"读不懂跳过"，TUI 一帧都收不到。性质：任意一串帧经 `encode_frame` 写出、按任意
    /// 方式切块（可以切在汉字中间）交给客户端的 `FrameParser`，读回来的正是原来那串帧，一帧不少、
    /// 一帧不多、没有一帧被跳过。
    #[test]
    fn every_encoded_frame_reads_back_through_the_client_parser(
        frames in prop::collection::vec(frame(), 0..6),
        cuts in prop::collection::vec(any::<usize>(), 0..10),
    ) {
        let wire: String = frames.iter().map(encode_frame).collect();
        let mut parser = FrameParser::default();
        let mut got = Vec::new();
        for chunk in split(wire.as_bytes(), &cuts) {
            for message in parser.push(chunk) {
                match message {
                    SseMessage::Frame(frame) => got.push(*frame),
                    other => prop_assert!(false, "没解成帧：{other:?}"),
                }
            }
        }
        prop_assert_eq!(got, frames);
    }
}

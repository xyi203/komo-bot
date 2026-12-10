//! 历史修复的属性测试（Anthropic Messages 驱动），见 `docs/regression-properties.md`。

use komo_kernel::types::ids::{Seq, ToolCallId};
use komo_kernel::types::turn::{ReplayMessage, Role, ToolCallRequest, ToolResultForModel};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{Assembled, MESSAGE_DELTA, MESSAGE_START, messages_with_cache, replay};

type Report = (Option<u64>, Option<u64>, Option<u64>, Option<u64>);

fn count() -> impl Strategy<Value = Option<u64>> {
    // 0 要常见：中转补的正是全 0 的 usage。
    prop::option::of(prop_oneof![2 => Just(0u64), 3 => 0u64..200_000])
}

fn usage_json((input, read, write, output): Report) -> Value {
    let mut usage = serde_json::Map::new();
    for (key, value) in [
        ("input_tokens", input),
        ("cache_read_input_tokens", read),
        ("cache_creation_input_tokens", write),
        ("output_tokens", output),
    ] {
        if let Some(value) = value {
            usage.insert(key.into(), json!(value));
        }
    }
    Value::Object(usage)
}

fn max_of(reports: &[Report], pick: impl Fn(&Report) -> Option<u64>) -> Option<u64> {
    reports.iter().filter_map(pick).max()
}

proptest! {
    /// 60530989：中转在 `message_delta` 里补全 0 的 usage，"以后到的为准"把
    /// `message_start` 报的真数盖成 0（用量行 `context 0 | in 0`）。性质：
    /// 一轮里不管 usage 怎样分散在 start / delta 帧里、哪些是 0、哪些缺项，每一项都是报过的最大值，
    /// 没报过就是未知。
    #[test]
    fn every_usage_field_is_the_largest_reported_in_the_round(
        start in (count(), count(), count(), count()),
        deltas in prop::collection::vec((count(), count(), count(), count()), 0..4),
    ) {
        let mut assembled = Assembled::default();
        assembled.absorb(
            Some(MESSAGE_START),
            &json!({ "message": { "usage": usage_json(start) } }).to_string(),
        );
        for delta in &deltas {
            assembled.absorb(
                Some(MESSAGE_DELTA),
                &json!({ "delta": {}, "usage": usage_json(*delta) }).to_string(),
            );
        }
        let all: Vec<Report> = std::iter::once(start).chain(deltas).collect();
        prop_assert_eq!(assembled.uncached_input, max_of(&all, |r| r.0));
        prop_assert_eq!(assembled.usage.cache_read, max_of(&all, |r| r.1));
        prop_assert_eq!(assembled.usage.cache_write, max_of(&all, |r| r.2));
        // message_start 的 output_tokens 是占位的 1，只有 delta 的算数。
        prop_assert_eq!(assembled.usage.output, max_of(&all[1..], |r| r.3));
    }
}

// ---------------------------------------------------------------- 回放与缓存断点

#[derive(Debug, Clone)]
enum Msg {
    User(String),
    /// 存过块的 assistant：块原样回放。
    Stored(Vec<Value>),
    /// 没存块的旧 assistant：文字 + 调用重建。
    Rebuilt(Option<String>, Vec<String>),
    Tool(Vec<String>),
}

fn block() -> impl Strategy<Value = Value> {
    prop_oneof![
        "[a-z一-龥]{0,6}".prop_map(|t| json!({ "type": "text", "text": t })),
        ("[a-z]{0,6}", "[a-z0-9]{1,4}")
            .prop_map(|(t, s)| json!({ "type": "thinking", "thinking": t, "signature": s })),
        "[a-z0-9]{1,6}".prop_map(
            |id| json!({ "type": "tool_use", "id": id, "name": "codemode", "input": {} })
        ),
        Just(json!({ "type": "redacted_thinking", "data": "xx" })),
    ]
}

fn msg() -> impl Strategy<Value = Msg> {
    prop_oneof![
        "[a-z一-龥]{0,6}".prop_map(Msg::User),
        prop::collection::vec(block(), 1..5).prop_map(Msg::Stored),
        (
            prop::option::of("[a-z]{1,4}"),
            prop::collection::vec("[a-z0-9]{1,4}", 0..3)
        )
            .prop_map(|(text, calls)| Msg::Rebuilt(text, calls)),
        prop::collection::vec("[a-z0-9]{1,4}", 1..3).prop_map(Msg::Tool),
    ]
}

fn to_replay(message: &Msg) -> ReplayMessage {
    let base = ReplayMessage {
        role: Role::User,
        seq: Seq(1),
        text: None,
        tool_calls: Vec::new(),
        tool_results: Vec::new(),
        provider_blocks: None,
    };
    match message {
        Msg::User(text) => ReplayMessage {
            text: Some(text.clone()),
            ..base
        },
        Msg::Stored(blocks) => ReplayMessage {
            role: Role::Assistant,
            provider_blocks: Some(Value::Array(blocks.clone())),
            ..base
        },
        Msg::Rebuilt(text, calls) => ReplayMessage {
            role: Role::Assistant,
            text: text.clone(),
            tool_calls: calls
                .iter()
                .map(|id| {
                    serde_json::from_value::<ToolCallRequest>(json!({
                        "call_id": format!("tc-{id}"),
                        "provider_call_id": id,
                        "name": "codemode",
                        "arguments": { "code": id },
                    }))
                    .unwrap()
                })
                .collect(),
            ..base
        },
        Msg::Tool(ids) => ReplayMessage {
            role: Role::Tool,
            tool_results: ids
                .iter()
                .map(|id| ToolResultForModel {
                    provider_call_id: id.clone(),
                    call_id: ToolCallId::from_raw(format!("tc-{id}")),
                    content: format!("out-{id}"),
                    is_error: false,
                    images: Vec::new(),
                })
                .collect(),
            ..base
        },
    }
}

/// 一条消息按协议应该贡献的块，按原顺序。
fn expected_blocks(message: &Msg) -> Vec<Value> {
    match message {
        Msg::User(text) => vec![json!({ "type": "text", "text": text })],
        Msg::Stored(blocks) => blocks.clone(),
        Msg::Rebuilt(text, calls) => text
            .iter()
            .filter(|t| !t.is_empty())
            .map(|t| json!({ "type": "text", "text": t }))
            .chain(calls.iter().map(|id| {
                json!({ "type": "tool_use", "id": id, "name": "codemode", "input": { "code": id } })
            }))
            .collect(),
        Msg::Tool(ids) => ids
            .iter()
            .map(|id| json!({ "type": "tool_result", "tool_use_id": id, "content": format!("out-{id}") }))
            .collect(),
    }
}

fn role_of(message: &Msg) -> &'static str {
    match message {
        Msg::User(_) | Msg::Tool(_) => "user",
        Msg::Stored(_) | Msg::Rebuilt(..) => "assistant",
    }
}

fn breakpoints(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map.values().map(breakpoints).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(breakpoints).sum(),
        _ => 0,
    }
}

fn strip_cache(messages: &[Value]) -> Vec<Value> {
    let mut out = messages.to_vec();
    for message in &mut out {
        for block in message["content"].as_array_mut().into_iter().flatten() {
            if let Some(map) = block.as_object_mut() {
                map.remove("cache_control");
            }
        }
    }
    out
}

proptest! {
    /// 55beb8e8（旧实现的 DeepSeek 400：回放时把 assistant 的块重新排了序）。新实现里同一类：
    /// 回放出来的消息角色严格交替，按顺序摊平所有块恰好是每条历史消息的块按原顺序拼接——
    /// 不丢、不重排、不改存下来的块。
    #[test]
    fn replay_keeps_every_block_in_order_and_roles_alternate(history in prop::collection::vec(msg(), 0..8)) {
        let replayed = replay(&history.iter().map(to_replay).collect::<Vec<_>>());
        for pair in replayed.windows(2) {
            prop_assert_ne!(&pair[0]["role"], &pair[1]["role"]);
        }
        let flat: Vec<Value> = replayed
            .iter()
            .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
            .collect();
        let expected: Vec<Value> = history.iter().flat_map(expected_blocks).collect();
        prop_assert_eq!(flat, expected);
        // 合并之后的角色序列就是原序列去掉相邻重复。
        let mut roles: Vec<&str> = history.iter().map(role_of).collect();
        roles.dedup();
        let got: Vec<&str> = replayed.iter().map(|m| m["role"].as_str().unwrap()).collect();
        prop_assert_eq!(got, roles);
    }

    /// ec44e017：修订更早的工具结果时补一个缓存断点，协议上限 4 个（系统提示与工具表各占 1）。
    /// 性质：不管修订落在哪条消息，messages 上最多 2 个断点，去掉断点后与原消息逐字节相同，
    /// 原列表不被改动。
    #[test]
    fn message_breakpoints_stay_within_the_protocol_limit(
        history in prop::collection::vec(msg(), 1..10),
        from in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let messages = replay(&history.iter().map(to_replay).collect::<Vec<_>>());
        let before = messages.clone();
        let revised_from = from.map(|index| index.index(messages.len()));
        let sent = messages_with_cache(&messages, revised_from);
        prop_assert!(sent.iter().map(breakpoints).sum::<usize>() <= 2);
        prop_assert_eq!(breakpoints(&Value::Array(messages.clone())), 0);
        prop_assert_eq!(strip_cache(&sent), before);
    }
}

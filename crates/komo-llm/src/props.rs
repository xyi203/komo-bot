//! 历史修复的属性测试（`docs/regression-properties.md`）：每条性质概括一类 bug，而不是复现
//! 当时那一个输入。撤回对应的修复，这里的测试会失败（文档里记了逐条核对的结果）。

use proptest::prelude::*;
use serde_json::{Map, Value, json};

use crate::json_repair::parse_arguments;
use crate::model_stream::merge_reported;
use crate::sse::{SseDecoder, SseEvent};
use crate::wire::{PROMPT_CACHE_KEY_MAX, with_prompt_cache_key};

/// 偏向多字节字符与 SSE 里有意义的符号的文本：ASCII、汉字、emoji、换行与冒号都要常见。
fn text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => "[a-z0-9 ]{0,6}",
        3 => "[一-龥，。]{0,4}",
        1 => "[😀-🙏]{0,2}",
        1 => Just(":".to_owned()),
        1 => Just("{\"k\":1}".to_owned()),
    ];
    prop::collection::vec(piece, 0..8).prop_map(|parts| parts.concat())
}

/// 一帧 SSE 事件：可选的 `event:` 名字 + 一到多行 `data:`。负载行里没有换行（协议要求）。
fn sse_event() -> impl Strategy<Value = (Option<String>, Vec<String>)> {
    (
        prop::option::of("[a-z_.]{1,12}"),
        // 每行以非空白字符开头：这里验的是切块，不是 `data:` 后空白与空行的协议细节。
        prop::collection::vec(
            ("[a-z{一-龥]", text()).prop_map(|(head, t)| head + &t.replace(['\n', '\r'], "")),
            1..3,
        ),
    )
}

fn render(events: &[(Option<String>, Vec<String>)], crlf: bool) -> String {
    let nl = if crlf { "\r\n" } else { "\n" };
    let mut out = String::new();
    for (name, lines) in events {
        if let Some(name) = name {
            out.push_str(&format!("event: {name}{nl}"));
        }
        for line in lines {
            out.push_str(&format!("data: {line}{nl}"));
        }
        out.push_str(nl);
    }
    out
}

/// 把字节按给定的切口切成若干段（切口可以落在一个字符的中间）。
fn split_at_cuts(bytes: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut points: Vec<usize> = cuts
        .iter()
        .map(|cut| {
            if bytes.is_empty() {
                0
            } else {
                cut % (bytes.len() + 1)
            }
        })
        .collect();
    points.sort_unstable();
    let mut chunks = Vec::new();
    let mut from = 0;
    for point in points {
        chunks.push(bytes[from..point].to_vec());
        from = point;
    }
    chunks.push(bytes[from..].to_vec());
    chunks
}

fn decode_all(chunks: &[Vec<u8>]) -> (Vec<SseEvent>, bool) {
    let mut decoder = SseDecoder::new();
    let mut frames = Vec::new();
    for chunk in chunks {
        frames.extend(decoder.push(chunk));
    }
    (frames, decoder.has_trailing_bytes())
}

proptest! {
    /// 8cc77544：网络分段切在半个汉字上，按段 `from_utf8_lossy` 出 U+FFFD。性质：任意合法
    /// UTF-8 的 SSE 文本，按任意方式切块喂进去，得到的帧与一次喂完相同，且不出现替换字符。
    #[test]
    fn sse_decoding_is_independent_of_how_the_bytes_are_chunked(
        events in prop::collection::vec(sse_event(), 0..5),
        crlf in any::<bool>(),
        cuts in prop::collection::vec(any::<usize>(), 0..12),
    ) {
        let wire = render(&events, crlf);
        let (whole, whole_trailing) = decode_all(&[wire.as_bytes().to_vec()]);
        let (chunked, chunked_trailing) = decode_all(&split_at_cuts(wire.as_bytes(), &cuts));
        prop_assert_eq!(&chunked, &whole);
        prop_assert_eq!(chunked_trailing, whole_trailing);
        prop_assert!(!wire.contains(char::REPLACEMENT_CHARACTER));
        for frame in &chunked {
            prop_assert!(
                !frame.data.contains(char::REPLACEMENT_CHARACTER),
                "乱码：{:?}",
                frame.data
            );
        }
        // 每一帧的负载就是它的 data 行按 \n 拼起来（空负载的帧不出）。
        let expected: Vec<String> = events
            .iter()
            .map(|(_, lines)| lines.iter().map(|l| l.trim_start().to_owned()).collect::<Vec<_>>().join("\n"))
            .filter(|data| !data.is_empty())
            .collect();
        let got: Vec<String> = whole.iter().map(|frame| frame.data.clone()).collect();
        prop_assert_eq!(got, expected);
    }

    /// 8cc77544（同一类的另一半）：流在半个字符处结束时要能看出来没收齐。
    #[test]
    fn a_stream_cut_inside_a_character_reports_trailing_bytes(prefix in "[a-z]{0,5}", ch in "[一-龥😀-🙏]") {
        let full = format!("data: {prefix}{ch}");
        let bytes = full.as_bytes();
        let mut decoder = SseDecoder::new();
        decoder.push(&bytes[..bytes.len() - 1]);
        prop_assert!(decoder.has_trailing_bytes());
    }

    /// 60530989：中转在后续帧里补全 0 或缺项的 usage，"以后到的为准"把真数盖成 0。
    /// 性质：合并结果只取决于报过的值的集合——是它们的最大值；没报过是 `None`；与到达顺序无关。
    #[test]
    fn merged_usage_is_the_maximum_of_what_was_reported(
        reports in prop::collection::vec(prop::option::of(0u64..1_000_000), 0..8),
    ) {
        let mut forward = None;
        for report in &reports {
            merge_reported(&mut forward, *report);
        }
        let mut backward = None;
        for report in reports.iter().rev() {
            merge_reported(&mut backward, *report);
        }
        let expected = reports.iter().flatten().copied().max();
        prop_assert_eq!(forward, expected);
        prop_assert_eq!(backward, expected);
    }

    /// 91b30799：Responses 带 `prompt_cache_key`，OpenAI 拒收超过 64 个字符的键。性质：任意
    /// 键（含多字节字符）写进请求体的都是它不超过 64 个字符的前缀，空键不写。
    #[test]
    fn the_prompt_cache_key_is_a_char_prefix_within_the_limit(key in "\\PC{0,100}") {
        let mut body = json!({ "model": "m" });
        with_prompt_cache_key(&mut body, &key);
        match body.get("prompt_cache_key") {
            None => prop_assert!(key.is_empty()),
            Some(sent) => {
                let sent = sent.as_str().unwrap();
                prop_assert!(sent.chars().count() <= PROMPT_CACHE_KEY_MAX);
                prop_assert!(key.starts_with(sent));
                prop_assert_eq!(sent.chars().count(), key.chars().count().min(PROMPT_CACHE_KEY_MAX));
            }
        }
    }
}

// ---------------------------------------------------------------- 工具参数（2b6c8b7d）

fn json_leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        text().prop_map(Value::String),
        "[\\\\\"\\n\\t/a]{0,6}".prop_map(Value::String),
    ]
}

fn json_value() -> impl Strategy<Value = Value> {
    json_leaf().prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-z_]{1,6}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

fn json_object() -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::btree_map("[a-z_]{1,6}", json_value(), 0..5)
        .prop_map(|map| map.into_iter().collect())
}

/// 模型常犯的写法：字符串里的换行、回车、制表符不转义，直接写出原字符。
fn with_raw_controls(serialized: &str) -> String {
    serialized
        .replace("\\\\", "\u{0}")
        .replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace("\\r", "\r")
        .replace('\u{0}', "\\\\")
}

proptest! {
    /// 合法 JSON 原样解析，修复层不碰它（两种 `complete` 都一样）。
    #[test]
    fn strict_arguments_pass_through_unchanged(object in json_object(), complete in any::<bool>()) {
        let value = Value::Object(object);
        let raw = serde_json::to_string(&value).unwrap();
        prop_assert_eq!(parse_arguments(&raw, complete), Some(value));
    }

    /// 2b6c8b7d：字符串里直接写了换行 / 制表符的参数整份被拒、模型重试到放弃。性质：任意对象
    /// 序列化后把字符串里的转义换成裸控制字符，解析出来的还是原来那个对象。
    #[test]
    fn raw_control_characters_inside_strings_are_repaired(object in json_object()) {
        let value = Value::Object(object);
        let raw = with_raw_controls(&serde_json::to_string(&value).unwrap());
        prop_assert_eq!(parse_arguments(&raw, true), Some(value.clone()));
        prop_assert_eq!(parse_arguments(&raw, false), Some(value));
    }

    /// 2b6c8b7d（不变式的另一半）：被截断的回复不执行任何调用——流没正常结束时，一个对象的
    /// 任何真前缀都解析不出参数。
    #[test]
    fn a_truncated_argument_is_never_accepted_from_an_incomplete_stream(
        object in json_object(),
        cut in any::<prop::sample::Index>(),
    ) {
        let raw = serde_json::to_string(&Value::Object(object)).unwrap();
        let boundaries: Vec<usize> = (0..raw.len()).filter(|i| raw.is_char_boundary(*i)).collect();
        let at = boundaries[cut.index(boundaries.len())];
        prop_assert_eq!(parse_arguments(&raw[..at], false), None);
    }

    /// 2b6c8b7d：流正常结束、只是少了收尾括号时补闭合。性质：在某个成员写完之后截断，补出来的
    /// 正是那几个成员——不多不少、值不变（不猜半截的值）。
    #[test]
    fn closing_a_cut_after_a_whole_member_keeps_exactly_those_members(
        members in prop::collection::vec(("[a-z_]{1,6}", json_value()), 1..5),
        keep in any::<prop::sample::Index>(),
    ) {
        let mut seen = std::collections::BTreeSet::new();
        let members: Vec<(String, Value)> =
            members.into_iter().filter(|(k, _)| seen.insert(k.clone())).collect();
        let keep = 1 + keep.index(members.len());
        let mut raw = String::from("{");
        for (index, (key, value)) in members.iter().enumerate() {
            if index > 0 {
                raw.push(',');
            }
            raw.push_str(&serde_json::to_string(key).unwrap());
            raw.push(':');
            raw.push_str(&serde_json::to_string(value).unwrap());
            if index + 1 == keep {
                break;
            }
        }
        let expected: Map<String, Value> = members.into_iter().take(keep).collect();
        prop_assert_eq!(parse_arguments(&raw, true), Some(Value::Object(expected)));
    }
}

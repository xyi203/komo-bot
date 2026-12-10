//! 历史修复的属性测试（Chat Completions 驱动），见 `docs/regression-properties.md`。

use proptest::prelude::*;
use serde_json::{Value, json};

use super::ChatAssembled;

type Report = (Option<u64>, Option<u64>, Option<u64>);

fn count() -> impl Strategy<Value = Option<u64>> {
    prop::option::of(prop_oneof![2 => Just(0u64), 3 => 0u64..200_000])
}

fn chunk((prompt, completion, cached): Report, usage_null: bool) -> String {
    if usage_null {
        return json!({ "choices": [], "usage": null }).to_string();
    }
    let mut usage = serde_json::Map::new();
    if let Some(prompt) = prompt {
        usage.insert("prompt_tokens".into(), json!(prompt));
    }
    if let Some(completion) = completion {
        usage.insert("completion_tokens".into(), json!(completion));
    }
    if let Some(cached) = cached {
        usage.insert(
            "prompt_tokens_details".into(),
            json!({ "cached_tokens": cached }),
        );
    }
    json!({ "choices": [{ "delta": {}, "finish_reason": null }], "usage": Value::Object(usage) })
        .to_string()
}

proptest! {
    /// 60530989：有的中转每一帧都带 usage（前面是 0 或缺项、最后才是真数，或真数之后再补一帧
    /// 全 0），"以后到的为准"把真数盖掉。性质：每一项都是这一轮报过的最大值，与帧的先后无关；
    /// `usage: null` 的帧不算报过。
    #[test]
    fn every_usage_field_is_the_largest_reported_in_the_stream(
        frames in prop::collection::vec(((count(), count(), count()), prop::bool::weighted(0.15)), 0..6),
    ) {
        let mut assembled = ChatAssembled::default();
        for (report, null) in &frames {
            assembled.absorb(&chunk(*report, *null));
        }
        let reported: Vec<Report> =
            frames.iter().filter(|(_, null)| !null).map(|(r, _)| *r).collect();
        let max = |pick: fn(&Report) -> Option<u64>| reported.iter().filter_map(pick).max();
        prop_assert_eq!(assembled.usage.input, max(|r| r.0));
        prop_assert_eq!(assembled.usage.output, max(|r| r.1));
        prop_assert_eq!(assembled.usage.cache_read, max(|r| r.2));
    }
}

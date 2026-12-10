//! 历史修复的属性测试（工具参数宽松转换，2b6c8b7d），见 `docs/regression-properties.md`。

use proptest::prelude::*;
use serde_json::{Map, Value, json};

use super::coerce_arguments;

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string"},
            "limit": {"type": "integer"},
            "ratio": {"type": "number"},
            "flag": {"type": "boolean"},
            "maybe": {"type": ["string", "null"]},
            "code": {"type": ["string", "integer"]},
            "nested": {"type": "object", "properties": {"count": {"type": "integer"}}},
            "list": {"type": "array", "items": {"type": "integer"}},
        },
        "required": ["path"],
    })
}

/// 一份按 schema 写对了的参数（可选字段可缺）。
fn valid() -> impl Strategy<Value = Map<String, Value>> {
    (
        "[a-z一-龥/0-9]{0,8}",
        prop::option::of(any::<i64>()),
        prop::option::of(-1.0e6f64..1.0e6),
        prop::option::of(any::<bool>()),
        prop::option::of(prop::option::of("[a-z0-9]{0,4}")),
        prop::option::of(prop::option::of(any::<i32>())),
        prop::option::of(prop::collection::vec(any::<i32>(), 0..4)),
    )
        .prop_map(|(path, limit, ratio, flag, maybe, nested, list)| {
            let mut map = Map::new();
            map.insert("path".into(), json!(path));
            if let Some(v) = limit {
                map.insert("limit".into(), json!(v));
            }
            if let Some(v) = ratio {
                map.insert("ratio".into(), json!(v));
            }
            if let Some(v) = flag {
                map.insert("flag".into(), json!(v));
            }
            if let Some(v) = maybe {
                map.insert("maybe".into(), json!(v));
            }
            if let Some(v) = nested {
                let mut inner = Map::new();
                if let Some(count) = v {
                    inner.insert("count".into(), json!(count));
                }
                map.insert("nested".into(), Value::Object(inner));
            }
            if let Some(v) = list {
                map.insert("list".into(), json!(v));
            }
            map
        })
}

/// 轻量模型的写法：数字、布尔写成字符串（`"3"` / `"true"`），可选字段填 null。
fn as_strings(map: &Map<String, Value>, which: &[bool]) -> Value {
    let mut out = Map::new();
    for (index, (key, value)) in map.iter().enumerate() {
        let stringify = which.get(index).copied().unwrap_or(false);
        let value = match (key.as_str(), value) {
            ("limit" | "ratio" | "flag", v) if stringify => json!(v.to_string()),
            ("nested", Value::Object(inner)) if stringify => Value::Object(
                inner
                    .iter()
                    .map(|(k, v)| (k.clone(), json!(v.to_string())))
                    .collect(),
            ),
            ("list", Value::Array(items)) if stringify => {
                Value::Array(items.iter().map(|v| json!(v.to_string())).collect())
            }
            (_, v) => v.clone(),
        };
        out.insert(key.clone(), value);
    }
    Value::Object(out)
}

proptest! {
    /// 写对了的参数原样不动；转换是幂等的。schema 允许 string 的字段（含 string|integer 联合），
    /// 长得像数字的字符串也是模型有意写的字符串，不转。
    #[test]
    fn valid_arguments_are_left_alone(args in valid(), code in prop::option::of("[1-9][0-9]{0,5}")) {
        let mut args = args;
        if let Some(code) = code {
            args.insert("code".into(), json!(code));
        }
        let args = Value::Object(args);
        let once = coerce_arguments(args.clone(), &schema());
        prop_assert_eq!(&once, &args);
        prop_assert_eq!(coerce_arguments(once.clone(), &schema()), once);
    }

    /// 把任意一部分数字 / 布尔写成字符串、再给缺着的可选字段填 null，转换回来就是原参数；
    /// 声明为 string 的字段即使长得像数字也不动；schema 接受 null 的 null 保留。
    #[test]
    fn stringified_scalars_and_optional_nulls_coerce_back(
        args in valid(),
        which in prop::collection::vec(any::<bool>(), 7),
        nulls in prop::collection::vec(any::<bool>(), 3),
        numeric_path in any::<bool>(),
    ) {
        let mut args = args;
        if numeric_path {
            args.insert("path".into(), json!("42"));
        }
        let mut sloppy = as_strings(&args, &which);
        for (key, null) in ["limit", "flag", "list"].iter().zip(&nulls) {
            if *null && !args.contains_key(*key) {
                sloppy[*key] = Value::Null;
            }
        }
        // 浮点写成字符串再读回可能差最后一位：比较时把 ratio 交给 serde 自己往返一次。
        let expected = Value::Object(args);
        let got = coerce_arguments(sloppy, &schema());
        // serde_json 默认的浮点解析不保证逐位往返（没开 float_roundtrip），所以字符串读回的
        // ratio 只要求等于 serde 把同一段文字再读一次的结果。
        let reparsed = |v: &Value| {
            serde_json::from_str::<Value>(&v.to_string()).ok().and_then(|v| v.as_f64())
        };
        let (got_ratio, want_ratio) = (got.get("ratio"), expected.get("ratio"));
        prop_assert_eq!(got_ratio.is_some(), want_ratio.is_some());
        if let (Some(g), Some(w)) = (got_ratio, want_ratio) {
            prop_assert!(g.as_f64() == w.as_f64() || g.as_f64() == reparsed(w), "{} vs {}", g, w);
        }
        let strip = |mut v: Value| { v.as_object_mut().unwrap().remove("ratio"); v };
        prop_assert_eq!(strip(got), strip(expected));
    }
}

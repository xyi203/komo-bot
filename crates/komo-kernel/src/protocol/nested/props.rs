//! 历史修复的属性测试（codemode 子调用摘要截断，0233a1e7），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::{cut_bytes, cut_chars};

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            3 => "[a-z0-9 ]{0,8}",
            3 => "[一-龥，。]{0,5}",
            1 => "[😀-🙏]{0,2}",
            2 => Just("\n".to_owned()),
        ],
        0..40,
    )
    .prop_map(|parts| parts.concat())
}

proptest! {
    /// 子调用参数 / 结果的摘要按字节或字符截，都只在字符边界上切，被截时以 "…" 收尾。
    #[test]
    fn nested_summaries_cut_on_char_boundaries(text in text(), limit in 0usize..120) {
        for (cut, within) in [
            (cut_bytes(&text, limit), (|c, l| c.len() <= l) as fn(&str, usize) -> bool),
            (cut_chars(&text, limit), |c: &str, l: usize| c.chars().count() <= l),
        ] {
            if cut == text {
                continue;
            }
            let body = cut.strip_suffix('…').expect("截断要以 … 收尾");
            prop_assert!(text.starts_with(body));
            prop_assert!(within(body, limit));
        }
    }
}

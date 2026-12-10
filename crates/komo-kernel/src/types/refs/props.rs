//! 历史修复的属性测试（事件预览截断），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::truncate_chars;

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
    /// 事件里 ≤1 KiB 的预览按字符边界截：结果是原文前缀、不超上限、且只少于上限不到一个字符。
    #[test]
    fn the_preview_is_the_longest_char_prefix_within_the_limit(text in text(), limit in 0usize..200) {
        let cut = truncate_chars(&text, limit);
        prop_assert!(text.starts_with(&cut));
        prop_assert!(cut.len() <= limit || cut == text);
        if cut.len() < text.len() {
            let next = text[cut.len()..].chars().next().unwrap();
            prop_assert!(cut.len() + next.len_utf8() > limit);
        }
    }
}

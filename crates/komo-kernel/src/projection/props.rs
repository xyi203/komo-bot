//! 历史修复的属性测试（工具结果投影），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::excerpt;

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
    /// 多字节字符被截成半个是本仓库反复出现的一类 bug（8cc77544 的 SSE、子进程摘录）。
    /// 投影的头尾摘录：头是原文前缀、尾是原文后缀，都落在字符边界上（切片本身不 panic 即证），
    /// 各不超预算，头 + 省略 + 尾 = 原文长度；放得下就整段给。
    #[test]
    fn the_decayed_excerpt_is_a_prefix_and_a_suffix_within_budget(
        text in text(),
        head_bytes in 0usize..120,
        tail_bytes in 0usize..120,
    ) {
        let cut = excerpt(&text, head_bytes, tail_bytes);
        prop_assert!(text.starts_with(cut.head));
        prop_assert!(text.ends_with(cut.tail));
        prop_assert_eq!(cut.head.len() + cut.omitted as usize + cut.tail.len(), text.len());
        if text.len() <= head_bytes + tail_bytes {
            prop_assert_eq!(cut.head, text.as_str());
            prop_assert_eq!(cut.omitted, 0);
        } else {
            prop_assert!(cut.head.len() <= head_bytes);
            prop_assert!(cut.tail.len() <= tail_bytes);
        }
    }
}

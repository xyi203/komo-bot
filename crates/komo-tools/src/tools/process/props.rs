//! 历史修复的属性测试（子进程输出摘录），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::{Excerpt, HEAD_LIMIT, TAIL_LIMIT};

/// 输出：一小段混合文本重复若干次，总长从几字节到超过头尾上限之和都有。生成的是
/// （片段, 次数），失败时打印的就是这两样，不是几十 KB 的全文。
fn output() -> impl Strategy<Value = (String, usize)> {
    let unit = prop::collection::vec(
        prop_oneof![3 => "[a-z0-9 \n]{0,5}", 3 => "[一-龥，。]{1,4}", 1 => "[😀-🙏]{1,2}"],
        1..6,
    )
    .prop_map(|parts| parts.concat())
    .prop_filter("非空", |unit| !unit.is_empty());
    // 一半放得下、一半放不下；跨过 HEAD_LIMIT 但放得下的那一段也覆盖到。
    (unit, 0usize..(HEAD_LIMIT + TAIL_LIMIT) * 2).prop_map(|(unit, target)| {
        let times = target / unit.len() + 1;
        (unit, times)
    })
}

fn split(bytes: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut points: Vec<usize> = cuts.iter().map(|cut| cut % (bytes.len() + 1)).collect();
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

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// 截取头尾时按字节截，会把汉字截成半个、预览里出 U+FFFD。性质：任意合法 UTF-8 输出按
    /// 任意方式分段到达，摘录里没有替换字符；放得下就是原文；放不下就是"原文的一个前缀 +
    /// 省略说明 + 原文的一个后缀"，三段长度加起来正好是原文，头尾各自几乎占满上限。
    #[test]
    fn the_excerpt_never_splits_a_character(
        (unit, times) in output(),
        cuts in prop::collection::vec(any::<usize>(), 0..6),
    ) {
        let text = unit.repeat(times);
        let mut excerpt = Excerpt::default();
        for chunk in split(text.as_bytes(), &cuts) {
            excerpt.push(&chunk);
        }
        let got = excerpt.into_string();
        prop_assert!(!got.contains(char::REPLACEMENT_CHARACTER), "摘录里有乱码");
        if text.len() <= HEAD_LIMIT + TAIL_LIMIT {
            prop_assert!(got == text, "放得下却不是原文");
            return Ok(());
        }
        let (head, rest) = got.split_once("\n…（中间省略 ").expect("有省略说明");
        let (omitted, tail) = rest.split_once(" 字节）…\n").expect("有省略说明");
        let omitted: usize = omitted.parse().unwrap();
        prop_assert!(text.starts_with(head));
        prop_assert!(text.ends_with(tail));
        prop_assert_eq!(head.len() + omitted + tail.len(), text.len());
        prop_assert!(head.len() + 4 > HEAD_LIMIT && head.len() <= HEAD_LIMIT);
        prop_assert!(tail.len() + 4 > TAIL_LIMIT && tail.len() <= TAIL_LIMIT);
    }
}

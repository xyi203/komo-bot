//! 历史修复的属性测试（令牌比较），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::constant_time_eq;

proptest! {
    /// b48bd278：API bearer 改成常数时间比较。不变式：它与 `==` 给出同一个答案——长度不同、
    /// 只差最后一个字节、只差第一个字节、完全相同都一样。
    #[test]
    fn constant_time_eq_agrees_with_equality(
        a in prop::collection::vec(any::<u8>(), 0..48),
        b in prop::collection::vec(any::<u8>(), 0..48),
        flip in any::<prop::sample::Index>(),
    ) {
        prop_assert_eq!(constant_time_eq(&a, &b), a == b);
        prop_assert!(constant_time_eq(&a, &a));
        // 前缀相同、长度不同的不算相等（只比公共部分是最容易写错的一种）。
        let half = a.len() / 2;
        prop_assert_eq!(constant_time_eq(&a, &a[..half]), a.is_empty());
        if !a.is_empty() {
            let mut c = a.clone();
            let at = flip.index(c.len());
            c[at] ^= 1;
            prop_assert!(!constant_time_eq(&a, &c));
        }
    }
}

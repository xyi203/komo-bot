//! 历史修复的属性测试（Gateway 抬 fd 上限，91b30799），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::{TARGET, candidates};

proptest! {
    /// 91b30799：一次要到 TARGET 被拒就放弃，macOS 上停在 256。性质：任意硬上限下，候选非空、
    /// 第一档是 min(硬上限, TARGET)、严格递减、没有一档超过硬上限（setrlimit 会拒）。
    #[test]
    fn open_file_candidates_descend_within_the_hard_limit(hard in prop_oneof![
        0u64..20_000,
        Just(u64::MAX),
        any::<u64>(),
    ]) {
        let steps = candidates(hard);
        prop_assert!(!steps.is_empty());
        prop_assert_eq!(steps[0], hard.min(TARGET));
        prop_assert!(steps.windows(2).all(|pair| pair[0] > pair[1]));
        prop_assert!(steps.iter().all(|step| *step <= hard));
    }
}

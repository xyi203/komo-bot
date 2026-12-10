//! 历史修复的属性测试（ID 的时间序，8cbdd71e），见 `docs/regression-properties.md`。

use jiff::{SignedDuration, Timestamp};
use proptest::prelude::*;

use super::uuid_v7_at;

/// 2000 年到 2100 年之间的毫秒。
fn millis() -> impl Strategy<Value = i64> {
    946_684_800_000i64..4_102_444_800_000
}

proptest! {
    /// 8cbdd71e：会话消息按秒级时间戳排序，同一秒里的几条顺序乱了；改为按 UUIDv7 的 id 排。
    /// 这依赖一条不变式：时刻先后不同（毫秒级）的两个 id，字符串序就是时间序——**同一秒内**
    /// 也是（生成器一半落在一秒以内，那正是原来出错的地方）。
    #[test]
    fn ids_from_different_milliseconds_sort_in_time_order(
        a in millis(),
        delta in prop_oneof![-999i64..1000, -1_000_000_000_000i64..1_000_000_000_000],
        sub_a in 0i64..1_000_000,
        sub_b in 0i64..1_000_000,
    ) {
        let b = a + delta;
        prop_assume!(delta != 0 && (946_684_800_000..4_102_444_800_000).contains(&b));
        let at = |ms: i64, sub: i64| {
            Timestamp::from_millisecond(ms).unwrap() + SignedDuration::from_nanos(sub)
        };
        let (x, y) = (uuid_v7_at(at(a, sub_a)).to_string(), uuid_v7_at(at(b, sub_b)).to_string());
        prop_assert_eq!(x < y, a < b);
    }
}

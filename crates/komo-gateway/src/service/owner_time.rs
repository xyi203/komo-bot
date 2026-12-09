//! 主人时区（`[owner] timezone`，`docs/redesign-bots.md` §9 第 1 条）：主动看看的时刻、整理的
//! 「今天」与 journal 日期、新建定时不给时区时的默认值都按它算。没写就取系统时区，保持原来的
//! 行为；写了认不出的名字（校验会报）也退回系统时区。

use komo_kernel::cron::TimeZone;
use komo_kernel::protocol::config::ConfigSnapshot;

/// 主人时区（jiff）：配置的，没有就系统的。
pub fn owner_zone(snapshot: &ConfigSnapshot) -> jiff::tz::TimeZone {
    snapshot
        .owner
        .timezone
        .as_deref()
        .and_then(|name| jiff::tz::TimeZone::get(name).ok())
        .unwrap_or_else(jiff::tz::TimeZone::system)
}

/// 主人时区的 IANA 名（定时用），系统时区也取不到名字时是 UTC。
pub fn owner_timezone(snapshot: &ConfigSnapshot) -> TimeZone {
    owner_zone(snapshot)
        .iana_name()
        .map(TimeZone::new)
        .unwrap_or_else(|| TimeZone::new("UTC"))
}

/// 主人时区里的今天。
pub fn owner_today(snapshot: &ConfigSnapshot, now: jiff::Timestamp) -> jiff::civil::Date {
    now.to_zoned_datetime(owner_zone(snapshot)).date()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_zone_wins_over_the_system_zone() {
        let mut snapshot = crate::service::test_support::sample_snapshot();
        snapshot.owner.timezone = Some("Asia/Shanghai".into());
        assert_eq!(owner_timezone(&snapshot), TimeZone::new("Asia/Shanghai"));
        // 2026-12-09T17:00Z 在北京已经是 12-10。
        let now: jiff::Timestamp = "2026-12-09T17:00:00Z".parse().unwrap();
        assert_eq!(owner_today(&snapshot, now).to_string(), "2026-12-10");
    }

    #[test]
    fn an_unset_or_unknown_zone_falls_back_to_the_system_zone() {
        let mut snapshot = crate::service::test_support::sample_snapshot();
        let system = jiff::tz::TimeZone::system();
        assert_eq!(owner_zone(&snapshot).iana_name(), system.iana_name());
        snapshot.owner.timezone = Some("Mars/Olympus".into());
        assert_eq!(owner_zone(&snapshot).iana_name(), system.iana_name());
    }
}

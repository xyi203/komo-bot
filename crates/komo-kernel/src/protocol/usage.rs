//! 用量聚合（`GET /v1/usage`，`docs/redesign-product.md` §2 第 2 点、§7）：按 bot、会话、天汇总
//! 请求数与各项 token、缓存命中率。日子按用户时区（`[owner] timezone`）切。
//!
//! **未知不是零**：provider 没报的缓存读 / 写不当 0。每一项带「报了的请求数」，一次都没报是 `None`，
//! 界面显示「未知」；命中率只按报了缓存读的那些请求算。

use serde::{Deserialize, Serialize};

/// `GET /v1/usage` 的查询：`bot` 不给 = 全部 bot；`days` 不给 = 7，取值 1..=31。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageQuery {
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default)]
    pub days: Option<u32>,
}

/// 一组请求的合计。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct UsageTotals {
    /// 模型请求数（一条 assistant 消息算一次）。
    pub requests: u64,
    /// 输入 token（含缓存读写的部分）。
    pub input: u64,
    pub output: u64,
    /// 推理 token；没有一次报过是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
    /// 缓存读；没有一次报过是 `None`（未知）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    /// 报了缓存读的请求数（少于 `requests` = 部分未知）。
    pub cache_read_reported: u64,
    /// 缓存写入；没有一次报过是 `None`（未知）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    pub cache_write_reported: u64,
    /// 缓存命中率 = 缓存读 / 输入，只算报了缓存读的请求；没有可算的是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_rate: Option<f64>,
}

/// 一天（用户时区的日历日，`YYYY-MM-DD`）。没有请求的日子也列出来，全是 0。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsageDay {
    pub date: String,
    pub totals: UsageTotals,
}

/// 一个会话（主对话、worker、定时、主动看看……）在这段时间里的合计。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct UsageSession {
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `main` / `normal` / `task`（worker）/ `cron`。
    pub kind: String,
    /// 派出它的会话（worker）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    pub totals: UsageTotals,
}

/// 一个 bot 的用量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotUsage {
    pub bot: String,
    pub name: String,
    pub totals: UsageTotals,
    /// 从早到晚，每天一格。
    pub days: Vec<UsageDay>,
    /// 最耗的会话在前（按输入 token），最多 [`USAGE_TOP_SESSIONS`] 个。
    pub sessions: Vec<UsageSession>,
}

/// 一次报告最多列这么多个会话。
pub const USAGE_TOP_SESSIONS: usize = 10;

/// `GET /v1/usage` 的回话。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UsageReport {
    /// 第一天与最后一天（今天），含两端。
    pub since: String,
    pub until: String,
    /// 切日子用的时区（IANA 名）。
    pub timezone: String,
    /// 有用量的 bot（指定了 `bot` 时只有它，没有用量也列出来）。
    pub bots: Vec<BotUsage>,
}

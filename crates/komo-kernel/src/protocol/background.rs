//! 后台工作进对话的接口类型（`docs/redesign-product.md` §4.2、§5）：运行记录（看不见的对话）与每轮的回执。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::protocol::http::TaskSummary;
use crate::types::ids::{RunId, SessionId};
use crate::types::status::SessionState;

/// `GET /v1/run-records` 的 query。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecordsQuery {
    /// 只看这个 bot 的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 最多几条（最新的在前）；没给 = 50，最多 500。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 运行记录的一行：一个隐藏的后台会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct RunRecord {
    pub session: SessionId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `look_around`（主动看看）、`routine`（主人建的定时）、`watchdog`、`other`。
    pub kind: String,
    /// 触发它的定时 id（`cron:<id>` 来源里解出来的）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<String>,
    pub state: SessionState,
    /// 此刻还有 Run 在跑。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub running: bool,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    /// 到这个时刻自动逻辑删除；存量迁移来的（不自动删）与保留期为 0 时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub delete_after: Option<Timestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunRecordsResponse {
    pub runs: Vec<RunRecord>,
    /// 保留期（天），0 = 不删。
    pub retention_days: u32,
}

/// 回执的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunReceiptKind {
    /// 派出了一个 worker：`target` 是它的会话。交回后客户端按任务清单的状态把这一行画成交回卡。
    Worker,
    /// 建了一个定时：`target` 是定时 id（一次性的是短号）。
    Automation,
}

/// 一轮（Run）里做的、要在回复下面出一行回执的事。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct RunReceipt {
    pub run: RunId,
    pub kind: RunReceiptKind,
    pub target: String,
    pub title: String,
    /// 定时：时间写成的那一段（`0 9 * * 1-5`、`20m 后`）；worker 为空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    /// worker：它此刻在任务清单里的样子（会话、状态、交回）；读不到（已清除）缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskSummary>,
}

/// `GET /v1/sessions/{id}/receipts`：这个会话里各轮的回执，按时间先后。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunReceiptsResponse {
    pub receipts: Vec<RunReceipt>,
}

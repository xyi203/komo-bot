//! 动态页一次性聚合接口（`GET /v1/activity`）与 Worker 详情接口（`GET /v1/workers/{id}`）的协议类型。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::cron::FiringStatus;
use crate::protocol::http::{
    InterventionSummary, ItemAsk, ItemStatus, MonitorSummary, TaskSummary,
};
use crate::protocol::orchestrate::AutomationSummary;
use crate::types::ids::ItemId;
use crate::types::item::Item;
use crate::types::suggestion::Suggestion;

/// `GET /v1/activity` 的可选查询参数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityQuery {
    /// 只看某个 bot（id、前缀或名字）；不传默认聚合全局。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// 已完成的混合列表每页条数。未传时保持旧客户端的全量响应。
    pub done_limit: Option<u32>,
    pub done_cursor: Option<String>,
}

/// 顶部「等你处理」的一张卡片。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityAttention {
    Ask {
        bot_id: String,
        bot_name: String,
        ask: ItemAsk,
    },
    Intervention {
        intervention: InterventionSummary,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        matter: Option<ItemId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        matter_title: Option<String>,
    },
    Suggestion {
        suggestion: Suggestion,
    },
}

/// 动态列表里的一行事项（含统一计算的 `status` 与挂载计数）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityItemRow {
    pub matter: Item,
    pub status: ItemStatus,
    pub attached_count: u32,
    pub attached_live: bool,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub time: Timestamp,
}

/// 动态列表里的一行未挂事项的 worker。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityWorker {
    pub bot_id: String,
    pub bot_name: String,
    pub task: TaskSummary,
}

/// 动态列表里的一行未挂事项的监听（附带所属会话显示名）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ActivityMonitor {
    pub monitor: MonitorSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

/// 动态列表「已完成」里未挂事项的非内置重复定时最近一次非 `queued` 执行记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ActivityCronRun {
    pub id: String,
    pub title: String,
    pub status: FiringStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Timestamp,
}

/// 「追踪中」标签内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityTracked {
    /// 追踪中的事项行（排除已进入 `attention` 的 `NeedsYou` 事项）。
    pub items: Vec<ActivityItemRow>,
    /// 未挂事项且在跑 / 在等的 worker。
    pub workers: Vec<ActivityWorker>,
    /// 未挂事项且活着的监听。
    pub monitors: Vec<ActivityMonitor>,
    /// 未挂事项、待触发的一次性定时。
    pub wakes: Vec<AutomationSummary>,
}

/// 「已完成」标签内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityDone {
    /// 已结案 / 搁置且无存活后台工作的事项。
    pub items: Vec<ActivityItemRow>,
    /// 已完成且未挂事项（且不在待答复中）的 worker。
    pub workers: Vec<ActivityWorker>,
    /// 已结束且未挂事项的监听。
    pub monitors: Vec<ActivityMonitor>,
    /// 未挂事项的非内置重复定时最近一次非 `queued` 执行记录。
    pub cron_runs: Vec<ActivityCronRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub next_cursor: Option<String>,
}

/// `GET /v1/activity`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityResponse {
    pub attention: Vec<ActivityAttention>,
    pub tracked: ActivityTracked,
    pub done: ActivityDone,
}

/// Worker 所属 bot 的简明信息（`GET /v1/workers/{id}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct WorkerBotInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

/// `GET /v1/workers/{id}`：单个 dispatched worker 详情（含已归档的）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkerDetailResponse {
    pub bot: WorkerBotInfo,
    pub task: TaskSummary,
    pub monitors: Vec<MonitorSummary>,
}

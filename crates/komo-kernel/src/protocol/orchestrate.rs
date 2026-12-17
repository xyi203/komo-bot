//! 编排命令的 HTTP 类型：`komo worker start|send|status`、`komo monitor start`
//! （`docs/lean.md` §2.2、§6.5）。
//!
//! 命令在 Run 里跑时带 [`CallerIdentity`]（来自 shell 的 `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL`）：
//! Gateway 核对 `run` 是那个会话此刻的 Run。身份只防误用，不是安全边界——脚本里的 shell 可以改
//! 环境变量。写请求都带命令行定的请求键，同键重发返回第一次的回话，不产生第二遍效果。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::ids::{RequestKey, RunId, SessionId};
use crate::types::model::Effort;

/// 谁在调：哪个会话的哪条 Run 里的哪次 shell 调用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerIdentity {
    pub session: SessionId,
    pub run: RunId,
    /// `KOMO_CALL`；只在审计里留着，请求键里的 `--again` 已经把它拼进去了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
}

/// `POST /v1/tasks`：派一个后台 worker。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerStartRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 带着派它的会话此刻的对话起步（不能同时给 `model` / `effort`）。
    #[serde(default)]
    pub fork: bool,
    /// 结果契约：一份 JSON Schema 对象。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<serde_json::Value>,
    /// `--item`：这个 worker 为哪个 Item 工作（必须是未结案的）；交回时往那个 Item 写 report 评论。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// `--worktree`：在 worker 自己的 git worktree 里干活（`docs/lean.md` §7.5）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
    /// `--keep`：交回后留几秒再自动归档，0 = 不自动归档；不给用 `[execution] worker_retention_days`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_secs: Option<u64>,
}

/// `POST /v1/tasks/{handle}/inputs`：给自己派出去的 worker 再说一句。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerSendRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<serde_json::Value>,
    /// `--item`：只用来核对 worker 绑定的 Item 没变（一个 worker 只为一个 Item 工作）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

/// `POST /v1/monitors`：挂一个监听。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorStartRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub title: String,
    /// 交给 `bash -c` 的脚本。
    pub command: String,
    /// 命令行所在的目录；不给就用会话的工作目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<u64>,
    #[serde(default)]
    pub resume_after_restart: bool,
    /// 只在进程退出时唤醒一次。
    #[serde(default)]
    pub on_exit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::types::monitor::MonitorDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_for: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    /// `--item`：把这个监听挂到哪个 Item 上（记进 Item 的触发器）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

/// 一次编排命令的回话：第一行给人读，`handle` 是机读的第二行（`handle=…`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct CommandReply {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
}

/// `POST /v1/monitors/{handle}/wait`（`komo monitor wait`）：等转后台的命令或脚本结束，至多
/// `timeout_secs`。对话会话里上限 9 秒（同 `bash` 的 sleep 限制），worker 会话 600 秒。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorWaitRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// `GET /v1/tasks/{handle}` 的 query：在 Run 里跑的命令带自己的会话，只查自己派出去的；不带是操作者。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerStatusQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

// ---------------------------------------------------------------- automation

/// `POST /v1/automations`：登记一个 automation。一次性（`after_secs` / `at`）是定时唤醒，只能在 Run 里登记
/// （要叫醒哪个会话）；重复（`every` / `cron`）接 Cron 调度器，存在独立的 `automations` 表里，`item` 只是可选的关联。
/// 四个时间字段恰好给一个。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationCreateRequest {
    /// 在 Run 里跑的命令带；终端里是 `None`。网页（操作者）不带，不进 TS。
    #[cfg_attr(feature = "ts", ts(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<CallerIdentity>,
    pub request_key: RequestKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_secs: Option<u64>,
    /// RFC 3339 时刻。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// `10m` / `1h` / `1d`：转成五字段表达式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 一次性：到点时给自己的备注；重复：每次触发的提示词。
    #[cfg_attr(feature = "ts", ts(as = "Option<String>"))]
    #[serde(default)]
    pub prompt: String,
    /// 重复：到点先跑这条 shell 命令，退出码 0 才触发。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    /// 重复 + 预检：预检第一次通过就触发一次，然后结束（条件等待，「CI 跑完叫我」）。触发叫醒登记它的会话。
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    #[serde(default, skip_serializing_if = "is_false")]
    pub once: bool,
    /// 重复：截止（RFC 3339 时刻或 `2h` / `1d`）。条件等待到截止还没触发过，带「到截止时间仍未满足」的
    /// 抬头触发一次再结束；别的重复到点停止调度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// 登记它的命令行（原样写进到点的抬头）。
    #[cfg_attr(feature = "ts", ts(as = "Option<String>"))]
    #[serde(default)]
    pub command: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationSummary {
    /// 一次性的是短号，重复的是目标 id。
    pub id: String,
    /// `once` / `every`（重复，含 `--every` 与 `--cron`）。
    pub kind: String,
    pub title: String,
    /// 一次性是到点时刻；重复是表达式与时区。
    pub schedule: String,
    /// 下一次触发；已经触发 / 取消 / 暂停的没有。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Timestamp>,
    /// 一次性：`pending` / `fired` / `cancelled`；重复：`active` / `paused` / `done`。
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// 一次性：登记它的会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    #[serde(default, skip_serializing_if = "is_false")]
    pub builtin: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationListResponse {
    pub automations: Vec<AutomationSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationRun {
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Timestamp,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationDetail {
    #[serde(flatten)]
    pub summary: AutomationSummary,
    /// 备注 / 提示词 / 命令。
    pub prompt: String,
    /// 重复的：到点先跑的预检命令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    /// 一次性的：登记于哪个 Run、哪条命令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// 重复的：条件等待（预检第一次通过就触发一次并结束）。
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    #[serde(default, skip_serializing_if = "is_false")]
    pub trigger_once: bool,
    /// 重复的：截止时刻。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AutomationRunsResponse {
    pub runs: Vec<AutomationRun>,
}

/// `GET /v1/automations` 的 query。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationListQuery {
    /// 带上已经触发 / 取消 / 跑完的。
    #[serde(default)]
    pub all: bool,
}

/// `komo automation migrate-areas`：每个领域一行——有定时的已经是 automation，没有的列给用户决定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AreaMigrationResponse {
    pub scheduled: Vec<AutomationSummary>,
    /// 没有定时的领域：`id@版本 标题`。
    pub unscheduled: Vec<String>,
}

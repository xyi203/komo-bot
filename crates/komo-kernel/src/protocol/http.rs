//! §13.1 最小接口的请求 / 响应类型与统一错误体。
//!
//! 「除最小健康检查外统一认证。提交输入、Cron 与 Memory 变更都支持幂等请求键；
//! 同一键对应不同内容则拒绝。」——所以每个**写**接口都带一个可选的
//! [`crate::types::ids::RequestKey`]，而 [`ErrorCode::RequestKeyConflict`] 是它对应的
//! 那个明确失败。
//!
//! 几个端点的响应类型在这里**定死**，免得服务端和客户端各自猜一个：
//!
//! | 端点 | 请求体 | 响应体 |
//! |---|---|---|
//! | `GET /auth/me` | — | [`AuthMeResponse`] |
//! | `POST /auth/device/token` | [`DeviceTokenRequest`] | [`DeviceTokenResponse`] |
//! | `POST /v1/auth/local-link` | — | [`LocalLinkResponse`] |
//! | `GET /v1/auth/sessions` | — | [`AuthSessionsResponse`] |
//! | `DELETE /v1/auth/sessions/{id}` | — | [`AuthRevokeResponse`] |
//! | `POST /v1/sessions` | [`CreateSessionRequest`] | [`SessionSummary`] |
//! | `POST /v1/matters` | [`ItemAddRequest`] | [`ItemDetail`] |
//! | `POST /v1/matters/{id}/{action}` | [`ItemActionRequest`] | [`ItemDetail`] |
//! | `GET /v1/models` | — | [`ModelsResponse`] |
//! | `GET /v1/config/check` | — | [`ConfigCheckResponse`] |
//! | `POST /v1/config/reload` | — | [`ConfigReloadResponse`]，失败走 [`ErrorBody`] |
//! | `GET /v1/config/models` | — | [`ConfigModelsResponse`] |
//! | `PUT /v1/config/model-providers/{id}` | [`ProviderUpsertRequest`] | [`ConfigEditResponse`] |
//! | `DELETE /v1/config/model-providers/{id}` | [`ConfigVersionRequest`] | [`ConfigEditResponse`] |
//! | `PUT /v1/config/models/{alias}` | [`ModelUpsertRequest`] | [`ConfigEditResponse`] |
//! | `DELETE /v1/config/models/{alias}` | [`ConfigVersionRequest`] | [`ConfigEditResponse`] |
//! | `PUT /v1/config/default-model` | [`DefaultModelRequest`] | [`ConfigEditResponse`] |
//! | `GET /v1/config/settings` | — | [`ConfigSettingsResponse`] |
//! | `PUT /v1/config/settings/{key}` | [`SettingRequest`] | [`ConfigEditResponse`] |
//! | `GET /v1/config/env` | — | [`ConfigEnvResponse`] |
//! | `PUT /v1/config/env` | [`EnvSetRequest`] | [`ConfigEditResponse`] |
//! | `DELETE /v1/config/env/{name}` | [`ConfigVersionRequest`] | [`ConfigEditResponse`] |
//! | `GET /v1/mcp` | — | [`McpServersResponse`] |
//! | `POST /v1/config/provider-models` | [`ProviderModelsRequest`] | [`ProviderModelsResponse`] |
//! | `POST /v1/mcp/disconnect` | [`McpReconnectRequest`] | [`McpReconnectResponse`] |
//!

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

#[path = "session.rs"]
pub mod session;
pub use session::*;

#[path = "activity.rs"]
pub mod activity;
pub use activity::*;

#[path = "item.rs"]
pub mod item;
pub use item::*;

#[path = "orchestrate.rs"]
pub mod orchestrate;
pub use orchestrate::*;
#[path = "starter.rs"]
pub mod starter;
pub use starter::*;

#[path = "usage.rs"]
pub mod usage;
pub use usage::*;

#[path = "bot_message.rs"]
pub mod bot_message;
pub use bot_message::*;

use super::config::{ConfigIssue, KeyPath, McpExposure, SourceFile};
use crate::types::ids::{CronJobId, ItemId, RequestKey, RunId, Seq, SessionId};
use crate::types::memory::MemoryScope;
use crate::types::model::{Effort, ModelPrice};
use crate::types::plan::{PlanHash, PlanSource};
use crate::types::status::{RunState, SessionState, WaitReason};

/// 统一错误体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ErrorBody {
    pub error: ApiError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    /// 与错误相关的键名（配置校验用）。不带值。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyPath>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            keys: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    Unauthorized,
    /// 同一请求键对应不同内容。
    RequestKeyConflict,
    /// 预期版本 / revision 不符（Memory 的 confirm / forget，文件覆盖）。
    VersionConflict,
    /// 请求本身不合法。
    InvalidRequest,
    /// 被拒绝（例如 `write` / `edit` 要写 komo 自己的状态，§7、§8.10）。
    Denied,
    /// 这个状态下做不了这件事（例如对已终态的 Run 取消）。
    Conflict,
    /// 配置校验不过。
    ConfigInvalid,
    /// 记忆服务（Hindsight）没配或连不上。只让记忆命令报错，不拦 Run。
    MemoryUnavailable,
    /// 引用的正文缺失或哈希不符——停止受影响任务，不重跑来掩盖损坏（§8.5）。
    Corrupt,
    Internal,
}

// ---- GET /healthz ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HealthResponse {
    /// 实例身份。**不能只凭 PID 或端口判断**（§3）。
    pub instance_id: String,
    pub version: String,
    pub protocol_version: u32,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub started_at: Timestamp,
    pub data_dir: String,
    /// 遥测导出状态（docs/observability.md §4）；`komo doctor` 显示。
    #[serde(default)]
    pub telemetry: TelemetryHealth,
}

/// OTLP 导出的现状：端点与最近一次导出的结果。`endpoint = None` = 没配，不上报。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TelemetryHealth {
    pub endpoint: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    #[serde(default)]
    pub last_ok_at: Option<Timestamp>,
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    #[serde(default)]
    pub last_error_at: Option<Timestamp>,
    pub last_error: Option<String>,
}

// ---- /auth/*、/v1/auth/*：登录（docs/redesign.md §2.9） ----

/// 这次请求是用哪种凭据认出来的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AuthCredentialKind {
    /// 浏览器的会话 cookie（OIDC 登录换来的）。
    Web,
    /// 桌面端 / CLI 的设备令牌（Bearer）。
    Device,
    /// 本机令牌（`runtime/gateway.json`，机器上的命令行用）。
    Local,
}

/// `GET /auth/me`（不需要登录，网页据此判断要不要跳去 `/auth/login`）：当前登录状态。永远是 200。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AuthMeResponse {
    pub authenticated: bool,
    /// 这台 Gateway 配了 `[auth.oidc]` 没有。`false` 时网页没有登录可走。
    pub oidc_configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<AuthCredentialKind>,
    /// OIDC 的 `sub`（本机令牌没有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// 当前这条登录状态的 id（本机令牌没有）；与 `GET /v1/auth/sessions` 里的 `id` 对得上。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AuthSessionKind {
    Web,
    Device,
}

/// 一条登录状态（网页会话或设备令牌）。不含令牌，也不含令牌的哈希。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AuthSessionView {
    pub id: String,
    pub kind: AuthSessionKind,
    /// 给人看的名字：网页是浏览器的 User-Agent 摘要，设备是客户端报的名字。
    pub label: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub last_used_at: Timestamp,
    /// 设备令牌不过期（`None`）；网页会话滑动续期。
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// 就是发这次请求的那一条。
    pub current: bool,
}

/// `GET /v1/auth/sessions`：没过期的登录状态，最近用过的在前（设置页「通用」或「关于」的设备清单）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AuthSessionsResponse {
    #[serde(default)]
    pub sessions: Vec<AuthSessionView>,
}

/// `DELETE /v1/auth/sessions/{id}`：吊销一条（该 cookie / 令牌立刻失效）。id 不存在是 404。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AuthRevokeResponse {
    pub revoked: bool,
}

/// `POST /auth/device/token` 的请求体：用设备登录回跳带回来的一次性授权码换长期设备令牌。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceTokenRequest {
    pub code: String,
    /// 发起登录时那个 `code_challenge` 的原像。
    pub code_verifier: String,
    /// 与发起登录时的 `redirect_uri` 完全相同。
    pub redirect_uri: String,
}

/// `POST /auth/device/token` 的响应。令牌只在这里出现一次，Gateway 只存它的哈希。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DeviceTokenResponse {
    /// 当 `Authorization: Bearer <token>` 用。
    pub token: String,
    /// 恒为 `Bearer`。
    pub token_type: String,
    /// 对应 `GET /v1/auth/sessions` 里的 `id`，吊销用。
    pub session_id: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// `POST /v1/auth/local-link` 的响应（只认本机令牌）：浏览器打开 `path`（相对 Gateway 根地址）就种上
/// 网页会话。给 `komo web` 用：没配 `[auth.oidc]` 的本机也能用网页。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LocalLinkResponse {
    /// `/auth/local?code=…`：一次性，两分钟内有效。
    pub path: String,
}

// ---- /v1/sessions ----

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
    /// 这段对话归哪个 bot（UUID 或名字，同 `komo --bot`）；没给是默认 bot（与加这个字段之前相同）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SessionCost {
    /// 当前正在跑的 Run 已花（美元）；没有 Run 或未配价格时 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_usd: Option<f64>,
    /// 当前生效模型是否配了价格（未配价格不显示 `$`）。
    pub priced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SessionSummary {
    pub session: SessionId,
    pub title: String,
    /// 生命周期状态（§8.10）。老客户端读到的是默认的 `active`（这个字段之前不存在）。
    #[serde(default = "session_still_active")]
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_state: Option<RunState>,
    /// **当前这条 Run 在等什么**（§8.4）。`komo session list` 的"为什么它不动"全靠这一格；
    /// 它只在 `current_state == Some(Waiting)` 时有值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_wait: Option<WaitReason>,
    pub applied_seq: Seq,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub updated_at: Timestamp,
    /// 会话用途：`main` / `normal` / `task`（`docs/background-tasks.md`）。
    /// 老客户端读到的是默认的 `"normal"`（这个字段之前不存在）。值镜像
    /// `komo_store::models::SessionKind::as_str()` 的那几个词——kernel 不依赖 store，这里
    /// 就不定义那个枚举本身，只带它的字符串表示。
    #[serde(default = "session_kind_default")]
    pub kind: String,
    /// 派出这个任务的会话（`kind == "task"` 才有值，`docs/background-tasks.md`）：
    /// 从 `sessions.origin` 的 `task:{parent}` 里解出来。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<SessionId>,
    /// 任务会话的短号（不带 `#`，`komo_kernel::types::handle`，2026-10-31）：与派出回执、`task_id`
    /// 同一个。老 Gateway 不带这一格，客户端退回会话 ID 后四位。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// 当前 Agent 与 Run 的用量和成本上限（阶段 1 会话头标签用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<SessionCost>,
    /// 后台运行的会话（主动看看、定时运行、watchdog，`docs/redesign-product.md` §5）：客户端不放进会话列表与
    /// 侧栏，在「运行记录」（`GET /v1/run-records`）里看。老 Gateway 不带，读成 `false`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

fn session_still_active() -> SessionState {
    SessionState::Active
}

fn session_kind_default() -> String {
    "normal".to_string()
}

/// `GET /v1/sessions` 的 query。逻辑删除过的会话默认不列（§8.10）。
///
/// 分页只做加法：**不带 `limit` 时返回全部**（老客户端不会被截断）；带了才按页给，并在还有下一页时
/// 回 `next_cursor`，下一次原样放进 `cursor`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListQuery {
    /// 把已逻辑删除的也列出来（`closing` / `deleted`；`purged` 只在显式查看单个会话时可见）。
    #[serde(default)]
    pub all: bool,
    /// 一页最多几条（1–500，超过按 500）。没给 = 不分页。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 上一页的 `next_cursor`，不透明；只在给了 `limit` 时有意义。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SessionListResponse {
    pub sessions: Vec<SessionSummary>,
    /// 还有下一页时的续扫位置（带 `limit` 请求才可能有）；没有更多就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

// ---- /v1/chats ----

/// 对话列的一行（`docs/redesign.md` §2.1）：主对话或一段支线对话。字段是 camelCase（新主页的约定）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct ChatRow {
    /// 背后的会话。
    pub id: SessionId,
    /// 是主对话（默认 Agent 的 `kind = main` 会话）。
    pub main: bool,
    pub title: String,
    /// 对话里最后一句话（用户或 Komo 说的，投进来的也算），截断过；还没有话是空串。
    pub last_message: String,
    /// 最后一句话的时刻；旧会话回落到最近一次改动、再回落到创建时刻。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub last_message_at: Timestamp,
    /// 有指向这段对话、还没答复的介入（停住的运行在等你）。
    pub waiting: bool,
    /// 这段对话此刻有一条 Run 在跑。
    pub running: bool,
    /// 绑定了目标（P22：这个目标的定时结果与提问发到这段支线）；网页在行上画一面小旗。主对话没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ChatGoal>,
    /// 这段对话归哪个 bot（UUID；会话行上没写 Agent 的算默认 bot）。老 Gateway 不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

/// 支线对话绑定的目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ChatGoal {
    pub id: ItemId,
    pub title: String,
}

/// `GET /v1/chats`：主对话固定第一，其余在等你的在前、再按 `lastMessageAt` 倒序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ChatListResponse {
    pub chats: Vec<ChatRow>,
    /// 等你的事的总数（对话图标上的数字）：指向列表里各段对话、还没答复的介入条数。
    pub waiting_count: u32,
}

// ---- /v1/tasks ----

/// `GET /v1/tasks` 的 query（`docs/tasks.md` §3）。分页同 [`SessionListQuery`]：不带 `limit` 就是全部。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskListQuery {
    /// 把已归档的（会话 `closing` / `deleted`）也列出来。
    #[serde(default)]
    pub all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 上一页的 `next_cursor`，不透明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// 只要带着这个目标的键的任务（`docs/goals.md` 的"任务与目标的关联"）。目标不必还存在：
    /// 键是任务上记下的，目标被删了照样找得回来。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ItemId>,
}

/// 任务带着的一个目标：id 加标题；目标已经不存在时只有 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TaskGoal {
    pub id: ItemId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// 任务现在的状态（读出来的，不落库；`docs/tasks.md` §3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// 有一条 Run 在跑或排着队。
    Running,
    /// 等你：有未答的介入，或最近一次交回是受阻。
    Waiting,
    /// 已交回：`outcome` 说明是完成、没说做完还是没有完成。
    Returned,
    /// 没有在跑的 Run，也没有交回过。
    Idle,
    /// 会话在关闭 / 已删除（归档）。
    Archived,
    /// 用户删除了它（逻辑删除，内容还在）：只在 `--all` 的清单里出现。
    Deleted,
}

/// 最近一次交回的结局（`state` 为 `returned` 或因受阻而 `waiting` 时有）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Done,
    Blocked,
    /// 交回了但没写状态行；旧数据没有记状态也是这个。
    Unstated,
    /// 失败、取消、预算。
    NotCompleted,
}

/// 任务从哪来：区分三种会话（`docs/tasks.md` §3.1，cron 以任务说明为准算任务）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskSource {
    /// 别的会话用 `task` 派出的（`dispatched_by` 是派出方）。
    Dispatched,
    /// 自己开的会话、群与话题的会话。
    Conversation,
    /// 定时任务触发的。
    Cron,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TaskSummary {
    /// 背后的会话。
    pub session: SessionId,
    /// 短号（不带 `#`），与派出回执、`task_id` 同一个。
    pub handle: String,
    pub title: String,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TaskOutcome>,
    pub source: TaskSource,
    /// 派出方会话（`source == dispatched`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_by: Option<SessionId>,
    /// 会话的创建时刻。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub started_at: Timestamp,
    /// 最近一次交回的时刻；没交回过（含没有派出方的会话）缺省。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    /// 工具轮数：在跑时是当前 Run 的，否则是最近一次交回的（旧数据缺省）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounds: Option<u32>,
    /// 还活着的监听数。
    pub monitors: u32,
    /// 带着的目标（"这件事是为这个目标做的"）；只用于找回与显示。目标已结案仍在列。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<TaskGoal>>"))]
    pub goals: Vec<TaskGoal>,
    /// 这段 worker 会话里最后一句话（截断过，同对话行的 `lastMessage`）。只有 `GET /v1/bots/{id}/activity`
    /// 的 `workers` 填（侧栏 worker 行的预览）；别的清单与老 Gateway 缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TaskListResponse {
    pub tasks: Vec<TaskSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

pub use crate::durable::working::WorkingMemory;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkingRequest {
    pub caller: CallerIdentity,
    #[serde(flatten)]
    pub update: WorkingUpdate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkingUpdate {
    Write { memory: WorkingMemory },
    Clear,
}

/// `POST /v1/sessions/{id}/context/edits` 的请求体（`komo context drop` / `replace`，`docs/lean.md` §4.7）：
/// 一条 [`crate::durable::context_edit::EditRequest`] 加上命令行在 Run 里带的调用方身份与请求键
/// （同键重发——模型重跑脚本——返回第一次的回话，不登记第二遍）。两个附加字段都可省，只发编辑也行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextEditRequest {
    #[serde(flatten)]
    pub edit: crate::durable::context_edit::EditRequest,
    /// `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL`；给了就要和路径里的会话一致。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<CallerIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// `POST /v1/sessions/{id}/context/edits` 的回答；`GET /v1/sessions/{id}/context` 回
/// [`crate::durable::context_edit::ContextListing`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextEditResponse {
    /// 登记号（会话内单调）。
    pub id: u64,
    /// 估计省下多少 token（替换时已扣掉摘要自己）。
    pub saved_tokens: u64,
    /// 一行人读回执。
    pub message: String,
}

/// `GET /v1/session-search` 的 query（`komo session search`，roadmap-muse S3）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchQuery {
    /// 关键词；空白分开的几个词要在同一条消息里都出现（不分大小写）。
    pub q: String,
    /// 最多给几个会话；没给 = 10，上限 50。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 一个命中的会话：最近命中的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchHit {
    pub session: SessionId,
    pub title: String,
    /// `main` / `normal` / `task`。
    pub kind: String,
    /// 最近一条命中的消息的时刻。
    pub matched_at: Timestamp,
    /// 任务会话的短号（`#12`）与派它的会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<SessionId>,
    /// 这个会话里还在跑的监听，每项 `#句柄「标题」`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<String>,
    /// 命中的消息条数。
    pub matches: u32,
    /// 最近几条命中的片段（`用户：…` / `助手：…` / `工具 bash：…`），新的在前。
    pub snippets: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchResponse {
    pub hits: Vec<SessionSearchHit>,
}

/// `GET /v1/monitors` 的 query（`komo monitor list`，roadmap-muse S4 看门狗要的只读入口）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorListQuery {
    /// 带上已结束的（登记里留着的最近几十条）；默认只列还在跑的。
    #[serde(default)]
    pub all: bool,
}

/// 一个监听（`monitor` 工具挂的，或转后台的 `bash`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MonitorSummary {
    /// 短号（`monitor_stop` 用它）。
    pub handle: String,
    pub title: String,
    /// 挂它的会话；那个 conversation 没登记 Session 时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// `starting` / `running` / `ended`。
    pub state: String,
    /// 结束的原因（`exit` / `timeout` / `stopped` ……），只有 `ended` 有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub started_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub deadline: Timestamp,
    /// 脚本的开头一段。
    pub command: String,
    /// 是转到后台的 `bash` 命令（不是 `monitor` 工具挂的监听）；旧 Gateway 不给，读成 `false`。
    #[serde(default)]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub ended_at: Option<Timestamp>,
    // 退出码或结束原因说明，不含 stdout、stderr。Gateway 写的中文句子，给模型看的；界面按
    // `reason` / `exit_code` 出各语言的状态，这句放详情里原样给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 脚本自己退出时的退出码（只有 `reason == "exit"` 且不是被信号终止的有；旧登记没有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// 结束时交回（或按 `delivery` 本该交回）的那条消息，留末尾约 2000 字；旧登记、被停掉的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// 结束消息交回挂它的会话了没有；旧登记、没结束的为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<bool>,
    /// 什么时候叫醒挂它的会话：`events`（每条事件）/ `exit`（结束时）/ `failure`（失败才叫）/
    /// `silent`（不叫）。旧 Gateway 不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MonitorListResponse {
    pub monitors: Vec<MonitorSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    #[serde(flatten)]
    pub summary: SessionSummary,
    /// 未完成的 Run。
    #[serde(default)]
    pub unfinished: Vec<RunSummary>,
    /// 这个会话上待处理的 Intervention（§7.5）。结果不明与阻塞都在这里，否则"卡住但清单为空"会从这一个入口重新长出来。
    #[serde(default)]
    pub pending: Vec<InterventionSummary>,
}

// ---- Session 生命周期（§8.10）----

/// `POST /v1/sessions/{id}/delete`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DeleteSessionRequest {
    /// 不等待未完成的 Run：立刻把它们各写一条明确取消，再进 `deleted`（§8.10）。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// `POST /v1/sessions/{id}/archive`：归档一段对话或一个 worker（逻辑删除，内容不动，能恢复）。
/// 主对话不能归档；还在跑（有在跑的 Run 或排着的输入）的被拒，除非 `stop`：先停下再归档。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ArchiveSessionRequest {
    /// 在跑的先停下（取消在跑的 Run、撤回排队的输入、停掉监听）再归档。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub stop: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SessionLifecycleResponse {
    pub session: SessionId,
    pub state: SessionState,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub changed_at: Timestamp,
    /// `now` 时被明确取消的未完成 Run。空数组 = 没有要处置的。
    #[serde(default)]
    pub cancelled: Vec<RunId>,
    /// 删除时要告诉操作者的话：worker 开的独立工作区（`--worktree`）不会自动清理，这里写明目录、分支和清理命令
    /// （`docs/lean.md` §7.5）。没有就空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub notices: Vec<String>,
}

/// `POST /v1/sessions/{id}/purge`：内容回收入 `purged`。引用没处置完就 409。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct PurgeSessionResponse {
    pub session: SessionId,
    pub state: SessionState,
    /// 这次回收掉的字节数（目录已不在时是 0——墓碑先落、内容后删，重跑是幂等的）。
    #[serde(default)]
    pub removed_bytes: u64,
}

/// 引用检查不过时的 409 正文：**列出要先处置什么**，不假装成功（§8.10）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PurgeBlocked {
    pub session: SessionId,
    pub blockers: Vec<PurgeBlocker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PurgeBlocker {
    /// 哪一类（`memory_evidence` / `checkpoint` / `delivery` / `cron_firing` / `unfinished_run`）。
    pub what: String,
    pub detail: String,
}

/// `POST /v1/reconcile`：立刻跑一次对账（§8.9）。幂等。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileResponse {
    /// 看了多少条非终态 Run。
    pub checked: u32,
    /// 交给 §8.4 决策表继续的。
    pub resumed: u32,
    /// 停成 `blocked` Intervention 的。
    pub blocked: u32,
    /// 无主的 `running` 回收成 `interrupted` 的。
    pub reclaimed: u32,
    /// `closing → deleted` 推进的会话数。
    pub closed: u32,
    /// 墓碑已落、内容还没删完，这次补齐的会话数。
    pub purged: u32,
    pub finished_at: Timestamp,
}

// ---- GET /v1/sessions/{id}/events ----

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EventQuery {
    /// 从哪个游标读起（不含）。
    #[serde(default)]
    pub from: Seq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 只对 JSON 分页生效：`tool.result` 不带 `body`（`preview` 还在），`message.assistant` 的
    /// `provider_blocks` 只留推理块，且只留 `type`、`summary`、`thinking`（没有密文与签名）。
    /// 再截短长正文（预览、工具参数、推理）、去掉 `run.completed.final_message` 与 `context.compacted.summary`，
    /// 截短或去掉的记在 `data.lean_cut`（字段路径 → 原字节数），全文按需取
    /// `GET /v1/sessions/{id}/events/{seq}`；不带 `session_id`，没有 `tool.planned`。
    /// 给只画对话的客户端省流量；不带就是完整事件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean: Option<bool>,
    /// 只对 JSON 生效，从尾部往前取：最新的 `last` 条（给了 `before` 就是 `seq < before` 里最新的），
    /// 再往前补到窗口里每条 Run 的第一条事件，一轮不切开。给了它 `from` 与 `limit` 不看；
    /// 回的页带 `older`。网页的对话先取尾部，往上滚再按 `before` 取更早的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<u32>,
    /// 与 `last` 一起用：只取这个 seq 之前的（不含）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EventPage {
    pub session: SessionId,
    #[cfg_attr(feature = "ts", ts(type = "Array<import('./WireEvent').WireEvent>"))]
    pub events: Vec<crate::events::Event>,
    pub next: Seq,
    #[serde(default)]
    pub more: bool,
    /// 只有 `last` 请求才有：这一页之前还有没有更早的事件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub older: Option<bool>,
    /// 只有 `last` 请求、且更早的事件里有估算成本时才有：那部分 `message.assistant` 的
    /// `cost_usd` 之和（网页的"已花"是整段的和，不能只算取到的那一截）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub older_cost_usd: Option<f64>,
}

// ---- GET / PUT /v1/sessions/{id}/model ----

/// `PUT /v1/sessions/{id}/model`：改这个会话（当前分支）用的模型 / effort，不发消息（网页输入框的
/// 模型胶囊）。给了才改：`model` / `effort` 为空串 = 回到默认（跟着 bot 的设置）。**下一轮起生效**：
/// 此刻有 Run 在跑，它接着用换之前的。worker 会话同样适用（盖过派它时指定的模型）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SetSessionModelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// `GET /v1/sessions/{id}/queue`：还在排队、没轮到的用户输入的原话（`komo.inbox` 里的那几项）。
///
/// 事件流在轮到之前只有 `run.accepted` / `run.queued`、没有正文（`message.user` 要等放置），刷新后或别的设备
/// 发的排队消息靠这里拿原话。系统递的内部输入（唤醒等）与 write 不在里面。鉴权同会话的其它接口；全局事件流
/// 照旧只说哪个会话变了，不带正文。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct QueuedInputs {
    /// 按排队顺序。
    pub items: Vec<QueuedInput>,
}

/// 一条排队中的用户输入。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct QueuedInput {
    /// 它那一轮的 run（= 这条输入的提交号，与事件流里 `run.accepted` 的 `run_id` 相同）。
    pub run: String,
    /// 原话（文字块拼起来）。
    pub text: String,
    /// 带的图片张数（字节不在这里）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub images: u32,
    /// 插话（等着并进正在跑的那一轮），不是排在后面的新一轮。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steer: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `GET` / `PUT /v1/sessions/{id}/model` 的回答：这个会话下一轮用什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SessionModel {
    /// 模型 alias（`GET /v1/models` 的 `id`）。
    pub model: String,
    /// 下一轮带的 effort；没有 = 不带（模型自己的默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 这个会话自己选过（model 或 effort），不是跟着 bot 的设置。
    #[serde(default)]
    pub custom: bool,
    /// 此刻在跑的那一轮还用着换之前的模型：选择从下一轮起生效。
    #[serde(default)]
    pub pending: bool,
}

// ---- POST /v1/sessions/{id}/runs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SubmitRunRequest {
    /// 幂等键。同一键重发返回原 Run（§8.5）。
    pub request_key: RequestKey,
    pub text: String,
    /// 本次 Run 的模型覆盖；不给就用当前快照的主模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// `text` 是一条 shell 命令，**不经模型直接跑**（TUI 的 `!`）。命令照样走 `bash`
    /// 工具与执行器，调用与结果记进会话，下一轮模型看得见。只有 HTTP 这一个入口——聊天
    /// 渠道没有，拿到 bot 对话权限不等于拿到这台机器的 shell。
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub shell: bool,
    /// **插话**（§6）：会话里有 Run 正在跑时，这句话不排到它后面，而是由它在下一次请求
    /// 模型之前并进去。TUI 发；没轮上（那条 Run 已经在给最终回答、停在等待上、模型不同）
    /// 就照常排队。
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub interject: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SubmitRunResponse {
    pub run: RunId,
    pub session: SessionId,
    pub seq: Seq,
    pub state: RunState,
    /// 这次命中了同一请求键的原 Run。
    #[serde(default)]
    pub deduplicated: bool,
    /// `!` 命令跑过 `[execution] detach_after_secs` 还没完，转到了后台：命令接着跑，跑完照常以一条
    /// `shell.command` 进历史。此时还没有落账的 submission，`run` 只是这条命令的临时身份
    /// （`shell-…`，`/v1/runs` 查不到），`state` 是 `running`，`seq` 是 0。
    #[serde(default, skip_serializing_if = "is_false")]
    pub detached: bool,
}

// ---- /v1/attachments：网页输入框里粘贴、拖入或选的图片与文件 ----

/// `POST /v1/attachments[?name=文件名]` 的回执（请求体就是文件的原始字节）。和聊天渠道收到的
/// 图片一样存进 `{workspaces_dir}/inbox/web/`（§11.2）：图片按内容哈希命名，其他文件放进以内容
/// 哈希命名的目录、保留原文件名。消息结构里没有附件，客户端把 [`Self::note`] 拼在用户文字的
/// 前面一起提交，模型自己用 `read`（或 bash）去看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct UploadAttachmentResponse {
    /// Gateway 这台机器上的绝对路径。
    pub path: String,
    /// 拼进正文的那一行说明，与聊天渠道的写法逐字相同。
    pub note: String,
    /// 认出是图片时才有：取回它的地址（`GET /v1/attachments/{收件箱}/{文件名}`），给界面显示缩略图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

// ---- /v1/runs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    pub run: RunId,
    pub session: SessionId,
    pub state: RunState,
    /// **在等什么**（`state == Waiting` 时有值，§8.4）。
    ///
    /// 少了这一格，"排队二十分钟"就只是一个状态：答不出在等人、等一个到点时刻、还是
    /// 在等同会话里更早的那条 Run。它是界面唯一的依据，也是 `/v1/interventions` 之外
    /// 唯一能看到 `Dependency` 的地方（依赖不进清单——那不是"等人"）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<WaitReason>,
    pub source: PlanSource,
    #[serde(default)]
    pub rounds: u32,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunDetail {
    #[serde(flatten)]
    pub summary: RunSummary,
    #[serde(default)]
    pub calls: Vec<ToolCallSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message: Option<String>,
    /// 本次 Run 用到的记忆条目（审计证据，§9.7）。
    #[serde(default)]
    pub memories: Vec<crate::types::turn::MemoryUse>,
    /// 注入这一段记忆时的召回诊断；`reused_pin` = 这条 Run 自己没有 `memory.injected`，
    /// 沿用的是这一段之前钉下的那一块。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall: Option<crate::types::memory::RecallDiagnostics>,
    /// 受理时冻结的模型名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 开始到进终态的毫秒数；没到终态为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// 失败原因（`runs.last_error`，缺则取 `run.failed` 的 `reason`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// 各轮 `message.assistant` 用量之和；一轮都没报则为 `None`，某一项没人报则那一项为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenTotals>,
    /// 这条 Run 里的上下文压缩 / 衰减 / 跳过事件，按发生顺序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compactions: Vec<CompactionSummary>,
    /// 各轮累计美元成本；一轮都没配价格 / 用量未知时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// 一条 Run 的 token 合计。未知不是零：没有任何一轮报过的项保持 `None`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenTotals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
}

/// 一次 `context.compacted` 的要点。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionSummary {
    /// `compacted` / `decayed` / `skipped`。
    pub outcome: String,
    /// 被摘要覆盖的那段原本多少 token（`compacted` 与 `decayed` 的决策里有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_tokens: Option<u64>,
    /// 压缩之后要重写进缓存的上下文大小。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_compaction_tokens: Option<u64>,
    /// `decayed`：换成短视图的调用数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decayed_calls: Option<u32>,
    /// 决策理由（snake_case）或 `skipped` 的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallSummary {
    pub call: crate::types::ids::ToolCallId,
    pub tool: String,
    pub state: crate::types::status::ToolCallState,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_hash: Option<PlanHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<crate::types::refs::OutputRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRunRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CancelRunResponse {
    pub run: RunId,
    pub state: RunState,
}

// ---- /v1/interventions（§7.5）----

/// 一条待处理的 Intervention。**清单是派生视图**：它是 `runs` 上的查询，没有自己的
/// 表——多一张表就多一处会与权威漂移的状态，而这次改造的全部理由
/// 就是不要那个（§8.9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionSummary {
    /// 答复时用的句柄：`verify` / `blocked` 都是 Run ID。
    pub handle: String,
    pub kind: InterventionKind,
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 停在哪一次逻辑调用上（`verify` 一定有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<crate::types::ids::ToolCallId>,
    /// 一句话："哪里不清楚"。
    pub question: String,
    /// 这一条**此刻**允许答复什么。列表项自带答案菜单，界面不必自己推——推错一个
    /// 界面就会给出一个按下去没反应的答案（§11.3 的 TUI 菜单是同一条理由）。
    #[serde(default)]
    pub verdicts: Vec<InterventionVerdict>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    /// 一次调用的结果不明，等人核对（§8.6）。
    Verify,
    /// 前提没了：引用损坏、旧执行者未确认、会话不可服务（§8.9）。
    Blocked,
}

impl InterventionKind {
    /// 这一类能答什么，按固定顺序（界面直接照抄）。
    pub fn verdicts(self) -> Vec<InterventionVerdict> {
        match self {
            InterventionKind::Verify => vec![
                InterventionVerdict::Satisfied,
                InterventionVerdict::NotPerformed,
                InterventionVerdict::Abandon,
            ],
            InterventionKind::Blocked => {
                vec![InterventionVerdict::Resolve, InterventionVerdict::Abandon]
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InterventionKind::Verify => "verify",
            InterventionKind::Blocked => "blocked",
        }
    }
}

/// 一个结论。**没有"我确认副作用已发生"这一条**——操作者可能看错，而账本一旦这么记
/// 就再也纠不回来（§7.5）。`Satisfied` 说的是"核对之后目标已经是那个样子"，不是"我相信
/// 它跑过了"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InterventionVerdict {
    /// `verify`：核对后目标已满足——给那次调用补一条结果，原 Run 继续。
    Satisfied,
    /// `verify`：确定没执行——标记后重新入队，那次调用按原计划重放（§8.4）。
    NotPerformed,
    /// `blocked`：前提已处理，**重新观察并重新决策**（不强行放行）。
    Resolve,
    /// 两类共有：这条 Run 到此为止。
    Abandon,
}

impl InterventionVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            InterventionVerdict::Satisfied => "satisfied",
            InterventionVerdict::NotPerformed => "not_performed",
            InterventionVerdict::Resolve => "resolve",
            InterventionVerdict::Abandon => "abandon",
        }
    }

    /// CLI / 聊天的写法。也认几个手滑得不算离谱的拼法（`not-performed`、`notperformed`）。
    pub fn parse(raw: &str) -> Option<InterventionVerdict> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "satisfied" | "done" => Some(InterventionVerdict::Satisfied),
            "not_performed" | "not-performed" | "notperformed" => {
                Some(InterventionVerdict::NotPerformed)
            }
            "resolve" | "retry" => Some(InterventionVerdict::Resolve),
            "abandon" | "cancel" => Some(InterventionVerdict::Abandon),
            _ => None,
        }
    }

    /// 这个结论属于这一类吗（§7.5：结论按种类分派，不混用）。
    pub fn allowed_for(self, kind: InterventionKind) -> bool {
        kind.verdicts().contains(&self)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterventionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<InterventionKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InterventionListResponse {
    pub interventions: Vec<InterventionSummary>,
}

/// 单项详情。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InterventionDetail {
    Verify {
        summary: InterventionSummary,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_hash: Option<PlanHash>,
        reason: String,
    },
    Blocked {
        summary: InterventionSummary,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionAnswerRequest {
    pub verdict: InterventionVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
    /// 在 komo 起的 Run 里调用时 CLI 带上的身份（`KOMO_SESSION` / `KOMO_RUN`）。介入的答复只能由人给出
    /// （网页、终端），带着其中任何一个都被拒——与 `item answer` 一样（`docs/lean.md` §7.6），防误用，不是安全边界。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
}

/// 答复的结果。**已答复的返回原结论，不报错**（§11.3）——同一人连点两次，第二次得到
/// 的是"已经答过了"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionAnswerResponse {
    pub handle: String,
    pub kind: InterventionKind,
    pub verdict: InterventionVerdict,
    /// 这条 Run 现在的状态（`abandon` 之后是 `cancelled`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_state: Option<RunState>,
    /// 一句人话，回执直接用它。
    pub note: String,
    /// 这次请求没有改变任何东西，返回的是之前那个结论。
    #[serde(default)]
    pub already_answered: bool,
}

// ---- 目标的手动触发（原 /v1/cron/{id}/run；定时并进目标，见 `protocol::item`）----

/// **使用独立请求幂等键，不冒充定时触发**（§10）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ManualCronRunResponse {
    pub job: CronJobId,
    pub session: SessionId,
    pub run: RunId,
    pub request_key: RequestKey,
}

// ---- /v1/memory：Hindsight（docs/lean.md §5）----

fn is_false(value: &bool) -> bool {
    !*value
}

/// `GET /v1/memory-provider`：Hindsight 存着的条目，一页（`docs/lean.md` §9.3）。只读。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemoryQuery {
    /// 按正文筛（提供方自己的子串匹配，不是召回）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemoryList {
    /// 装的是哪家（`hindsight`）；没配记忆服务是 `None`，其余字段都空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 记忆服务的地址（`[memory.hindsight] url`，只读，改要去 config.toml）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 它自带控制台的地址（同一台机器的 9999 端口）：删除与编辑去那里，komo 不重做。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    #[serde(default)]
    pub items: Vec<ProviderMemory>,
    /// 符合条件的总数（不只这一页）。
    #[serde(default)]
    pub total: u64,
    /// 问不通的原因。不当作这次请求失败：内置记忆照常列。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 外部提供方的一条。id 是它自己的（不带 `<提供方>:` 前缀）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemory {
    pub id: String,
    pub text: String,
    /// 提供方自己的分类（Hindsight：`world` / `experience` / `observation`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub scope: MemoryScope,
    /// 记下的事发生的时刻。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Option<Timestamp>,
}

/// `POST /v1/memory/recall`：按一句话召回（`docs/lean.md` §5.5）。
///
/// 作用域由调用方会话决定，请求里没有这个字段，多给一个字段就是 400：`session` 与 `run` 要么都给
/// （脚本里的 shell，Gateway 按这个会话的 Agent 定放行哪些作用域）、要么都不给（操作者，查全部）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 操作者按某个 bot 查：只看这个 bot 自己召回得到的作用域（与它在 Run 里 `komo memory recall` 看到的
    /// 一样）。不给 = 操作者看全部作用域。与 `session` / `run` 互斥（在 Run 里 bot 由会话决定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallResponse {
    pub hits: Vec<MemoryRecallHit>,
}

/// 召回的一条。`score` 是 Hindsight 的最终分数；`at` 是它记下的事发生的时刻（服务给了才有）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallHit {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Option<Timestamp>,
}

/// `POST /v1/memory/retain`：交一段话给 Hindsight 记下（`docs/lean.md` §5.4「手动」）。`session` 与 `run`
/// 的规则同 [`MemoryRecallRequest`]；也没有 scope 字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRetainRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryRetainResponse {
    /// 交给 Hindsight 的幂等键（`document_id`）：同一段话再交一次是覆盖。
    pub key: String,
}

/// `POST /v1/memory/forget`：把 `{bot_dir}/MEMORY.md` 里逐字匹配的一行移到 `memory/archive.md`（`docs/lean.md` §7.9）。
/// 在 Run 里调的（带 `session` 与 `run`）按这个会话的 Agent；终端里的用 `agent`，不给就是默认 Agent。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryForgetRequest {
    pub fact: String,
    /// 改共享记忆（「关于用户」）而不是这个 bot 的。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `POST /v1/memory/edit`：改 bot 的文档（`docs/memory-redesign.md` §5.1）。谁能改什么由 Gateway 按调用会话定（§5.2）；
/// 在 Run 里调的（带 `session` 与 `run`）按这个会话的 bot，终端里用 `agent`，不给就是默认 bot。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEditRequest {
    pub op: MemoryEditOp,
    /// 改共享记忆（「关于用户」）：只有 `add` / `replace` / `apply`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryEditOp {
    /// 加一行到 `MEMORY.md` 顶部。
    Add { text: String },
    /// 逐字匹配的旧行换成新行，旧行进 `memory/archive.md`。
    Replace { old: String, new: String },
    /// 整份写一份主题文档 `memory/<topic>.md`。
    Write { topic: String, text: String },
    /// 整份换掉 `SOUL.md`。
    Soul { text: String },
    /// 几个行操作一次做完，全成或全不成（`komo memory apply`）。
    Apply { ops: Vec<MemoryLineOp> },
}

/// `komo memory apply` 的一行：`{"add": "…"}`、`{"replace": ["原文", "新的一行"]}`、`{"forget": "原文"}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryLineOp {
    Add(String),
    Replace(String, String),
    Forget(String),
}

/// `POST /v1/memory/read`：读 bot 的文档。不给 `topic` 回 `MEMORY.md` 全文与主题列表；`archive` 读 `memory/archive.md`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default)]
    pub archive: bool,
    /// 读共享记忆（「关于用户」）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `POST /v1/agents/tidy-up`：开 / 关一个 Agent 的 Tidy-up（`komo tidy-up set`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TidyUpSetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub enabled: bool,
    /// 在 Run 里调时的调用方（CLI 读 `KOMO_SESSION` / `KOMO_RUN`）：别的 bot 发起的轮次不能改设置（`docs/redesign-bots.md` §3.3）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub caller: Option<super::orchestrate::CallerIdentity>,
}

/// `POST /v1/memory/migrate`：把 aux.db 里的内置记忆交给 Hindsight（一次性，`docs/lean.md` §5.7）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryMigrateRequest {
    /// 只数一数、不交。
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryMigrateResponse {
    /// 要迁的条数（生效的与候选的，已遗忘 / 被取代 / 归档的不迁）。
    pub total: u64,
    /// 这一次交给 Hindsight 的条数；`dry_run` 时恒为 0。
    pub sent: u64,
    /// 交不过去的条数：失败的留在原处，重跑只补这些（同一个幂等键，已交的是覆盖）。
    pub failed: u64,
    /// 第一条失败的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_error: Option<String>,
}

// ---- GET /v1/models ----

/// 可选模型清单里的一项。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ModelMenuEntry {
    /// 配置目录 alias；提交 Run / Cron 时使用它。
    pub id: String,
    /// 面向人的显示名；省略时等于 alias。
    #[serde(default)]
    pub name: String,
    /// 上游服务使用的真实 model id。
    #[serde(default)]
    pub model: String,
    /// 连接默认值来自哪个 `model_providers.<name>`；独立配置时为 `standalone`。
    pub provider: String,
    /// 实际协议适配器，如 `responses` / `chat_completions`。
    #[serde(default)]
    pub api_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 这个模型支持的档位。**空表就是"一档都不支持"**，不是"还不知道"——不知道的模型
    /// 不该出现在给人挑的清单里（§13.3「能力未知……无法确定时拒绝该显式参数」）。
    #[serde(default)]
    pub efforts: Vec<Effort>,
    /// 当前配置里的主模型。
    #[serde(default)]
    pub default: bool,
    /// 百万 token 美元单价；未配时不显示成本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelsResponse {
    pub models: Vec<ModelMenuEntry>,
}

// ---- /v1/config ----

/// `GET /v1/config/check`：只读，**不改变运行中的 Gateway**（§3 的命令表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigCheckResponse {
    /// 空 = 校验通过。
    #[serde(default)]
    pub issues: Vec<ConfigIssue>,
    /// 当前**生效**配置的加载时间。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub loaded_at: Timestamp,
    /// 各来源文件与它们的 mtime。和 `loaded_at` 对不上就是"文件改了但没装上"（§3）。
    #[serde(default)]
    pub sources: Vec<SourceFile>,
    /// 每个 completion alias 的上下文窗口与来源。旧服务端不带这个字段。
    #[serde(default)]
    pub model_windows: Vec<ModelWindow>,
}

/// 窗口取值的来源：配置 > provider `/models` > 未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WindowSource {
    Config,
    Provider,
    Unknown,
}

/// `komo config check` 里一个 completion alias 的上下文窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ModelWindow {
    pub alias: String,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub window: Option<u64>,
    pub source: WindowSource,
    /// 只在 `Unknown` 时有：探测中 / provider 没报告 / 失败原因。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub detail: Option<String>,
}

/// `POST /v1/config/reload`：校验通过才装，装完报告差异。
///
/// **校验不过不走这个响应**——走 [`ErrorBody`] 的 [`ErrorCode::ConfigInvalid`]，`keys`
/// 带定位；旧快照原样保留（§3 第 1 步：「校验不过的配置永远不会被装上，哪怕只错一个
/// 键」）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigReloadResponse {
    /// 变化了的键名，**不带值**（§3 第 3 步）。
    #[serde(default)]
    pub changed: Vec<KeyPath>,
    /// 其中只在启动时生效的那些——这些**没有**生效，要 `komo gateway restart`（§3 第 4
    /// 步：不静默忽略，也不假装已生效）。
    #[serde(default)]
    pub start_only: Vec<KeyPath>,
    /// 装上了，但有话要说（例如"某渠道 enabled 但 allow_from 为空"）。
    #[serde(default)]
    pub warnings: Vec<ConfigIssue>,
    /// `mcp.*` 有键变化时，每台 MCP 服务器此刻的状态（`docs/mcp.md` §2.2）。重载不等握手：
    /// 刚加的、刚改的多半还是"连接中"。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<McpServerStatus>>"))]
    pub mcp: Vec<McpServerStatus>,
}

/// `GET /v1/config/models`：文件里**写着的**模型配置（§3「从 Web 改模型配置」）。
///
/// 不是展开后的快照：看到的就是要改的。凭证只给"在不在"，**不给值**。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigModelsResponse {
    /// `config.toml` 与 `.env` 内容的哈希；写的时候原样带回来，对不上就 409。
    pub version: String,
    pub providers: Vec<ProviderEntry>,
    /// 只有 completion 类。
    pub models: Vec<ConfigModelEntry>,
    /// 两个文件的路径，给"去文件里改"的提示用。
    pub config_path: String,
    pub env_path: String,
}

/// 一个 `[model_providers.<id>]`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderEntry {
    pub id: String,
    /// 设置页显示的名字（`name`）；没写就显示 `id`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    /// 凭证所在的变量名（`env_key`，旧拼法 `api_key_env` 也读成它）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    /// 不走变量的凭证来源（目前只有 `"chatgpt"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// `env_key` 指向的变量此刻有没有值；`auth` 不走变量时为 `true`，什么都没写时为 `false`。
    pub key_set: bool,
}

/// 一个 completion 类的 `[model.<alias>]`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigModelEntry {
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 不挂 provider、自己写了 `base_url` 的模型项：网页上只看不改它的端点。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub standalone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
}

/// `PUT /v1/config/model-providers/{id}`：整份写这个 provider 的几个键（没给的键删掉），
/// 表里别的键与注释不动。`Debug` 不印 `api_key` 的值。
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderUpsertRequest {
    pub version: String,
    /// 改名：先把这一项搬到这个新名字下，再按其余字段写。省略或同名 = 不改名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<String>,
    /// 显示名称；省略 = 不写（显示 id）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// 这个 provider 的整份模型目录：给了就按它增改、删掉目录外原来挂在它上面的模型；省略 = 不动模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ProviderModelRequest>>,
    /// 要写进 `.env` 的 key。省略 = 不动现有的值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for ProviderUpsertRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderUpsertRequest")
            .field("version", &self.version)
            .field("rename", &self.rename)
            .field("name", &self.name)
            .field("models", &self.models)
            .field("base_url", &self.base_url)
            .field("api_backend", &self.api_backend)
            .field("env_key", &self.env_key)
            .field("auth", &self.auth)
            .field("timeout_secs", &self.timeout_secs)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// `PUT /v1/config/models/{alias}`：整份写这个模型的几个键，表里别的键与注释不动。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ModelUpsertRequest {
    pub version: String,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
}

/// provider 表单模型目录里的一行。`alias` 是 `[model.<alias>]` 的名字，`model` 是上游 id。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderModelRequest {
    pub alias: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
}

/// `POST /v1/config/provider-models`：问一个（还没存的、或已有的）provider 有哪些模型。
/// 端点、协议取请求里的，没给就取 `provider` 那一项；key 取请求里的 `api_key`，没给就按
/// `env_key`（或那一项的凭证变量）从 `.env` 读。`Debug` 不印 key。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderModelsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for ProviderModelsRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderModelsRequest")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_backend", &self.api_backend)
            .field("env_key", &self.env_key)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// provider 报上来的模型 id，按它给的顺序。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderModelsResponse {
    #[serde(default)]
    pub models: Vec<String>,
}

/// 删除只带版本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigVersionRequest {
    pub version: String,
}

/// 写完之后：模型、常用设置、环境变量三份新视图（共用一个新 `version`），以及这次重载的
/// 报告（变了哪些键，不带值）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigEditResponse {
    pub models: ConfigModelsResponse,
    #[serde(default)]
    pub settings: ConfigSettingsResponse,
    #[serde(default)]
    pub env: ConfigEnvResponse,
    pub reload: ConfigReloadResponse,
}

/// `GET /v1/config/settings`：白名单里的常用设置（§3「从 Web 改常用设置与环境变量」）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigSettingsResponse {
    pub version: String,
    pub settings: Vec<ConfigSetting>,
}

/// 一项常用设置。`key` 是文件里的点路径（`memory.retrieval.mode`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigSetting {
    pub key: String,
    pub kind: SettingKind,
    /// 文件里写的值；没写为空，生效的是默认。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub value: Option<serde_json::Value>,
    /// 当前快照里生效的值。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub effective: Option<serde_json::Value>,
    /// `choice` 的可选值。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Integer,
    Number,
    Choice,
}

/// `PUT /v1/config/settings/{key}`。`value: null` = 删掉这一行，回到默认。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SettingRequest {
    pub version: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub value: Option<serde_json::Value>,
}

/// `GET /v1/config/env`：变量名与状态，**不带任何值**。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigEnvResponse {
    pub version: String,
    pub vars: Vec<EnvVarEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EnvVarEntry {
    pub name: String,
    /// `.env` 里有这一行。没有的是配置引用了却缺的名字。
    pub in_file: bool,
    /// `.env` 或进程环境里有非空值。
    pub set: bool,
    /// 引用它的配置项，如 `provider magpie`、`MCP linear`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub used_by: Vec<String>,
}

/// `PUT /v1/config/env`：一次设一批变量。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EnvSetRequest {
    pub version: String,
    pub vars: Vec<EnvAssignment>,
}

/// 一个变量的新值。值是凭证：`Debug` 只印名字，免得哪条日志把它带出去。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EnvAssignment {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for EnvAssignment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvAssignment")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// 一台 MCP 服务器此刻的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpServerStatus {
    pub name: String,
    pub state: McpServerState,
    /// 连不上的原因，或要登录时的提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `POST /v1/mcp/reconnect`：点名的 MCP 服务器断开重连（`docs/mcp.md` §2.5）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpReconnectRequest {
    /// `[mcp.servers.<name>]` 里的名字；空 = 全部。
    #[serde(default)]
    pub servers: Vec<String>,
}

/// `POST /v1/mcp/disconnect` 也用这两个：点名的几台（空 = 全部）断开，交回断开后的状态。
/// 重连等握手：每台服务器连完之后的状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpReconnectResponse {
    #[serde(default)]
    pub servers: Vec<McpServerStatus>,
}

/// `GET /v1/mcp`：每台 MCP 服务器此刻的样子（`docs/mcp.md` §2.6）。不等握手、不重连。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpServersResponse {
    #[serde(default)]
    pub servers: Vec<McpServerView>,
}

/// 一台服务器：状态之外，再带传输方式与最近一次握手列出的工具。命令、URL、变量名不给。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpServerView {
    pub name: String,
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub transport: McpTransportKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub oauth: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub exposure: McpExposure,
    /// 整台开关（`[mcp.servers.<name>] enabled`，持久）。`false` 时 `state` 是 `disabled`，不连接。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 它在哪：stdio 只有程序名（basename，不带参数——参数里可能有令牌），http 是 URL（去掉查询串与账号）。设置页「连接」表的说明行。
    /// 凭证不在里面（`env` / `bearer_token_env` 只是变量名，不给）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// 最近一次握手列出、按 `tools` 白名单挑过的（含关着的）；没连上过就是空的。
    #[serde(default)]
    pub tools: Vec<McpToolView>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    Stdio,
    Http,
}

/// 服务器上的一个工具（原名）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpToolView {
    pub name: String,
    /// 服务器给的说明，只取第一行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `tool_exposure` 覆盖之后的实际值。
    pub exposure: McpExposure,
    /// 这个工具有没有开着（`disabled_tools` 里没有它）。关着的不进模型的工具表，也调不了。
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub outward: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub read_only: bool,
}

/// 照 pi 的 `connecting / connected / needs-auth / failed`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum McpServerState {
    Connecting,
    Connected,
    NeedsAuth,
    Failed,
    /// 操作者手动断开（`POST /v1/mcp/disconnect`）：重连之前不自动再连，调它的工具报错。
    /// 只管到重启；要持久关闭用 [`McpServerState::Disabled`]。
    Disconnected,
    /// 配置里整台关着（`enabled = false`，`PUT /v1/mcp/{name}`）：不连接、工具不挂，重启后仍是这样。
    Disabled,
}

/// `PUT /v1/mcp/{name}`、`PUT /v1/mcp/{name}/tools/{tool}`、`PUT /v1/skills/{name}` 的请求体：开或关。
/// 不带 `version`——一项开关，重复写同一个值无害（MCP 的写 `config.toml`，与别的设置同一把锁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EnabledRequest {
    pub enabled: bool,
}

/// `GET /v1/skills`：每个 skill 一行（搜索路径顺序，同名被盖住的不列）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SkillsResponse {
    #[serde(default)]
    pub skills: Vec<SkillView>,
}

/// 一个 skill。`enabled = false` 的不进系统提示的目录行，`skill://` 也读不到。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SkillView {
    pub name: String,
    /// frontmatter 的 `description`，折成一行；没写就是空串。
    pub description: String,
    /// `SKILL.md` 所在的目录（它的搜索根下的那个子目录）。
    pub path: String,
    /// 来自哪一类根。
    pub source: SkillSource,
    pub enabled: bool,
    /// 开着、却不进目录行的原因（平台或工具不满足、`SKILL.md` 缺 description）；进了就没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// skill 的来源：配置里 `paths.skill_dirs` 声明的、komo 自己的 `~/.komo/skills`、与其他本地 agent
/// 共享的 `~/.agents/skills`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    Configured,
    Komo,
    Shared,
}

// ---------------------------------------------------------------- 一轮改了哪些文件

/// 一条 Run 改了哪些文件（`GET /v1/runs/{id}/changes`，照 DeepSeek Harness 的
/// workspace-changes）。Gateway 在这条 Run 第一次执行工具之前与收尾时各给工作树拍一次 git
/// 快照，`write` / `edit` 第一次碰的文件另存一份改前的整文件；只活在 Gateway 进程里，
/// 重启之后先前的 Run 没有这份记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunChanges {
    pub run: RunId,
    /// 这条 Run 的工作目录；`path` 相对它。
    pub cwd: String,
    pub files: Vec<ChangedFile>,
    /// 改动的文件总数；`files` 最多带 [`MAX_CHANGED_FILES`] 个。
    pub total: usize,
}

/// 一份记录最多带这么多个文件。
pub const MAX_CHANGED_FILES: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ChangedFile {
    /// 在工作目录里是相对路径，否则是绝对路径。
    pub path: String,
    /// 给人看、也用来排序的路径：相对路径、仓库里工作目录之上的 `../`、家目录下的 `~/`，
    /// 其余是绝对路径。
    pub display: String,
    pub change: FileChange,
    /// 增删行数；二进制或太大（没读）的文件没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub binary: bool,
    /// 超过整文件副本的上限，没有存下来：只知道改了，给不出对比。
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub oversized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

/// 一个会话里 Gateway 还记得的各条 Run 的改动（`GET /v1/sessions/{id}/changes`），按 Run 先后。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SessionChanges {
    pub runs: Vec<RunChanges>,
}

/// 一个文件这一轮的对比（`GET /v1/runs/{id}/changes/{index}`）：开始与收尾两份之间的
/// unified diff，三行上下文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct FileDiff {
    pub path: String,
    pub display: String,
    pub status: DiffStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Text,
    Binary,
    Oversized,
    /// 两份内容相同（比如只差末尾换行之外什么都没变）。
    Identical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct LookAroundSetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<crate::types::agent::LookAroundFrequency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekdays_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    /// 在 Run 里调时的调用方（CLI 读 `KOMO_SESSION` / `KOMO_RUN`）：别的 bot 发起的轮次不能改设置（`docs/redesign-bots.md` §3.3）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub caller: Option<super::orchestrate::CallerIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionAddRequest {
    pub caller: super::orchestrate::CallerIdentity,
    pub request_key: RequestKey,
    pub title: String,
    pub why: String,
    pub ask: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SuggestionListResponse {
    pub suggestions: Vec<crate::types::suggestion::Suggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SuggestionActReply {
    pub suggestion: crate::types::suggestion::Suggestion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_body_round_trips() {
        let body = ErrorBody {
            error: ApiError::new(ErrorCode::RequestKeyConflict, "同一请求键对应不同内容"),
        };
        let text = serde_json::to_string(&body).unwrap();
        assert!(text.contains("request_key_conflict"), "{text}");
        assert_eq!(serde_json::from_str::<ErrorBody>(&text).unwrap(), body);
    }

    #[test]
    fn a_verdict_belongs_to_its_kind() {
        // 旧客户端可能还带着 `scope`：忽略，不报错。
        let request: InterventionAnswerRequest =
            serde_json::from_str(r#"{"verdict":"satisfied","scope":"once"}"#).unwrap();
        assert_eq!(request.verdict, InterventionVerdict::Satisfied);

        // 结论按种类分派，不混用（§7.5）：
        assert!(InterventionVerdict::Satisfied.allowed_for(InterventionKind::Verify));
        assert!(!InterventionVerdict::Satisfied.allowed_for(InterventionKind::Blocked));
        assert!(InterventionVerdict::Resolve.allowed_for(InterventionKind::Blocked));
        assert!(!InterventionVerdict::Resolve.allowed_for(InterventionKind::Verify));

        // 审批与确认卡都删掉了：`approval` / `confirm` 不是种类，`approve` / `reject` 不是答复。
        assert!(serde_json::from_str::<InterventionKind>(r#""approval""#).is_err());
        assert!(serde_json::from_str::<InterventionKind>(r#""confirm""#).is_err());
    }

    #[test]
    fn a_verdict_parses_the_way_operators_type_it() {
        assert_eq!(
            InterventionVerdict::parse("not-performed"),
            Some(InterventionVerdict::NotPerformed)
        );
        assert_eq!(
            InterventionVerdict::parse(" DONE "),
            Some(InterventionVerdict::Satisfied)
        );
        assert_eq!(
            InterventionVerdict::parse("yes"),
            None,
            "y / yes 是审批的写法，已经删了"
        );
        assert_eq!(InterventionVerdict::parse("Approve"), None, "确认卡已删");
        assert_eq!(InterventionVerdict::parse("maybe"), None);
        assert_eq!(InterventionKind::Verify.as_str(), "verify");
    }

    #[test]
    fn a_submit_response_without_the_dedup_flag_reads_as_new() {
        let response: SubmitRunResponse =
            serde_json::from_str(r#"{"run":"run-1","session":"sess-1","seq":1,"state":"queued"}"#)
                .unwrap();
        assert!(!response.deduplicated);
        assert_eq!(response.state, RunState::Queued);
    }
}

// ---- /v1/bots（`docs/lean.md` §9.7：主页 = bot） ----

/// 列表里一个 bot 的状态：一行状态就读它。`needs_you`：有停住的运行在等你（介入）；`asking`：有 `item ask`
/// 的问题等你回答；`running`：有 Run 在跑；其余 `idle`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BotStatus {
    NeedsYou,
    Asking,
    Running,
    Idle,
}

/// 一个 bot = 一个目录（`bots/<slug>/bot.toml`）。主会话（Home Chat）没有就建，点 bot 就进它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotRow {
    /// Bot 的固定 UUID；路由 `/bots/:id`。
    pub id: String,
    /// 可编辑的显示名字（允许中文与空格）。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// 是配置里的 `default_bot`（`/` 跳到它）。
    pub default: bool,
    /// 模型 alias（每个 bot 必配）。
    pub model: String,
    /// 推理强度覆盖；未设则沿用模型默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 沙箱档位：`full` / `workspace-write` / `read-only`。
    pub sandbox: String,
    /// 主会话。
    pub session: SessionId,
    pub status: BotStatus,
    /// 指向这个 bot 的、还没答复的介入条数。
    pub needs_you: u32,
    /// 这个 bot 提的、还没答复的 `item ask` 条数。
    pub asks: u32,
    /// 主会话此刻有一条 Run 在跑。
    pub running: bool,
    /// 主会话最后一句话，截断过；还没有话是空串。
    pub last_message: String,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub last_message_at: Timestamp,
    /// 下一次 automation 的时刻（一次性的、重复的、主动看看、Tidy-up 里最近的）；没有排上的缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub next_automation_at: Option<Timestamp>,
}

/// `GET /v1/bots`：需要用户的在前（介入、提问），其余按最近活动。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotListResponse {
    pub bots: Vec<BotRow>,
    /// 等你的事的总数（导航里 Bots 上的数字）：各 bot 的介入加提问。
    pub waiting_count: u32,
}

/// `POST /v1/bots`：新建一个 bot（只填名字即可，自动分配 uuid 与英文 slug 目录）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotCreateRequest {
    /// 显示名字（允许中文与空格）。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `full`（默认）/ `workspace-write` / `read-only`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// 从内置模板开始（[`BotTemplate::id`]）：建好后写进模板的 `SOUL.md` 开头，主动看看关掉。没给是空白 bot。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// `PUT /v1/bots/{id}`：改名字、头像、模型、effort、沙箱档位；给了才改，空串 = 回到默认（`name`/`model` 不可为空）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// 「别的 bot 怎么看它」一行；空串 = 清掉（回到取 `SOUL.md` 第一句）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// 接受其他 bot 的消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_bot_messages: Option<bool>,
    /// 每天最多发给别的 bot 几条（1–500）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_messages_per_day: Option<u32>,
}

/// bot 设置页读的：一个 bot 的定义与主动看看、Tidy-up 的现状。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotDetail {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub default: bool,
    pub session: SessionId,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub sandbox: String,
    /// 记忆模式：`shared` / `private` / `off`（只读；`off` 的 bot 不能搜 Hindsight）。
    pub memory: String,
    pub tidy_up: bool,
    pub look_around_enabled: bool,
    pub look_around_every: crate::types::agent::LookAroundFrequency,
    pub look_around_weekdays_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_around_focus: Option<String>,
    /// 「别的 bot 怎么看它」（`bot.toml` 的 `card`）；没填缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// 接受其他 bot 的消息（默认开）。
    #[serde(default = "default_accept")]
    pub accept_bot_messages: bool,
    /// 每天最多发给别的 bot 几条（默认 30）。
    #[serde(default = "default_per_day")]
    pub bot_messages_per_day: u32,
}

fn default_accept() -> bool {
    true
}

fn default_per_day() -> u32 {
    crate::types::agent::DEFAULT_BOT_MESSAGES_PER_DAY
}

/// 一份 bot 文档（或共享文档）此刻的样子（`docs/memory-redesign.md` §10）：
/// `GET /v1/bots/{id}/documents/{path}`、`GET /v1/shared/documents/{path}`。还没有这份时 `revision` 为 0、正文为空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentView {
    pub path: String,
    pub content: String,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// 字节上限（只有 `MEMORY.md` 有：bot 4096、共享 2048）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 文档清单里的一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentSummary {
    pub path: String,
    pub revision: u32,
    pub bytes: u32,
    pub updated_at: String,
    /// 正文第一行非空文字（主题文档的标题），列表上显示。
    pub title: String,
}

/// `GET /v1/bots/{id}/documents`、`GET /v1/shared/documents`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentListResponse {
    pub documents: Vec<DocumentSummary>,
}

/// 修订列表里的一版（新的在前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentRevisionView {
    pub revision: u32,
    /// owner / model / tidy_up / system。
    pub author: String,
    pub reason: String,
    pub bytes: u32,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

/// `GET …/documents/{path}/revisions`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentRevisionsResponse {
    pub revisions: Vec<DocumentRevisionView>,
}

/// `PUT …/documents/{path}`：整份写（`SOUL.md`、`MEMORY.md`、主题；共享的只有 `MEMORY.md`）。
/// `expected` 是开始编辑时的 revision：之后被改过就 409（「它刚改过，看一下再存」），不带就直接覆盖。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentPutRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<u32>,
}

/// `POST …/documents/{path}/restore`：把第 `revision` 版存成新的一版。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentRestoreRequest {
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<u32>,
}

/// `MEMORY.md` 的一次改动（`POST /v1/bots/{id}/memory`、`POST /v1/shared/memory`），回这份 `MEMORY.md` 的 [`DocumentView`]。
/// **不整份覆盖**：删与换走 `komo memory forget` 的语义，原行进 `memory/archive.md`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum BotMemoryEdit {
    /// 加一行（标题之后）。
    Add { text: String },
    /// 忘掉一行：`line` 是 `MEMORY.md` 里那一行的原文。
    Forget { line: String },
    /// 换一行：旧行（原文 `line`）进 archive，原位写上 `text`。
    Replace { line: String, text: String },
    /// 撤销回执里的一条（§7）：去掉 `remove`、把 `restore` 放回原位，不进 archive。
    /// `expected` 是回执里这份文档的 revision，之后又改过就 409。
    Revert {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        remove: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        restore: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected: Option<u32>,
    },
}

/// 回执里的一行改动：加（只有 `new`）、忘（只有 `old`）、改（都有）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryLineChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

/// 一轮里一份文档的改动（`docs/memory-redesign.md` §7）。`MEMORY.md` 按行给；`SOUL.md` 与主题给前后全文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentChange {
    /// `bot` 或 `shared`。
    pub scope: String,
    /// bot UUID；共享的是空串。
    pub bot: String,
    pub path: String,
    /// 这一轮之前的那一版（撤销整份 = 恢复它）与这一轮存下的最后一版（撤销时作期望值）。
    pub from_revision: u32,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<MemoryLineChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// 一轮（一条 Run）的记忆回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunMemoryChanges {
    pub run: String,
    pub documents: Vec<DocumentChange>,
}

/// `GET /v1/sessions/{id}/memory-changes`：这个会话里每一轮改了哪些记忆，按轮的先后。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryChangesResponse {
    pub runs: Vec<RunMemoryChanges>,
}

/// `GET /v1/bots/{id}/activity`：活动面板里归这个 bot 的几块（事项与建议另走 `/v1/matters`、`/v1/suggestions?agent=`）。
/// 归属沿用对话的落话规则：发起它们的会话在这个 bot 名下。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotActivity {
    /// Needs you：这个 bot 提的、还没答复的 `item ask`，最早的在前。
    pub asks: Vec<ItemAsk>,
    /// 停住等你的运行（介入）。
    pub interventions: Vec<InterventionSummary>,
    /// Workers：它派出去的会话，在跑的在前、再按最近。
    pub workers: Vec<TaskSummary>,
    /// Automations：一次性、重复（含主动看看）、Tidy-up；已结束的不列。
    pub automations: Vec<crate::protocol::orchestrate::AutomationSummary>,
    /// 侧栏「已归档（n）」的 n：已归档的支线对话（同 `GET /v1/chats?bot=&archived=true`）加已归档的 worker
    /// （同 `GET /v1/bots/{id}/archived-workers`），两边各按那两个清单的上限截。网页只为这个数不再首屏取两份清单，
    /// 展开时才取。老 Gateway 不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub archived: Option<u32>,
}

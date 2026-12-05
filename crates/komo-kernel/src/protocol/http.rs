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
//! | `POST /v1/memories/{id}/confirm` | [`MemoryRevisionRequest`] | [`MemoryDetail`] |
//! | `POST /v1/memories/{id}/classify` | [`MemoryClassifyRequest`] | [`MemoryDetail`] |
//! | `POST /v1/memories/{id}/forget` | [`MemoryRevisionRequest`] | [`MemoryDetail`] |
//! | `POST /v1/memories/{id}/restore` | [`MemoryRevisionRequest`] | [`MemoryDetail`] |
//! | `POST /v1/memory-sweep` | [`MemorySweepRequest`] | [`MemorySweepResponse`] |
//! | `POST /v1/memory-consolidate` | [`MemoryConsolidateRequest`] | [`MemoryConsolidateResponse`] |
//! | `POST /v1/matters` | [`MatterAddRequest`] | [`MatterDetail`] |
//! | `POST /v1/matters/{id}/{action}` | [`MatterActionRequest`] | [`MatterDetail`] |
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
//! | `PUT /v1/config/embedding-models/{alias}` | [`EmbeddingUpsertRequest`] | [`ConfigEditResponse`] |
//! | `DELETE /v1/config/embedding-models/{alias}` | [`ConfigVersionRequest`] | [`ConfigEditResponse`] |
//! | `GET /v1/mcp` | — | [`McpServersResponse`] |
//! | `POST /v1/config/provider-models` | [`ProviderModelsRequest`] | [`ProviderModelsResponse`] |
//! | `POST /v1/mcp/disconnect` | [`McpReconnectRequest`] | [`McpReconnectResponse`] |
//!
//! `confirm` 与 `forget` 都返回**整条**记忆而不是一个 `{ok:true}`：它们带着预期
//! revision 来，回去的那条才说得清现在是第几版（§9.6 的幂等就是靠这个比出来的）。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

#[path = "session.rs"]
pub mod session;
pub use session::*;

#[path = "matter.rs"]
pub mod matter;
pub use matter::*;

use super::config::{ConfigIssue, KeyPath, McpExposure, SourceFile};
use crate::types::ids::{CronJobId, MatterId, MemoryId, RequestKey, RunId, Seq, SessionId};
use crate::types::memory::{
    ArmScore, MemoryApplication, MemoryItem, MemoryKind, MemoryScope, MemoryState, RetrievalMode,
};
use crate::types::model::{Effort, EmbeddingSpace};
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// 支线对话绑定的目标。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ChatGoal {
    pub id: MatterId,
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
    pub goal: Option<MatterId>,
}

/// 任务带着的一个目标：id 加标题；目标已经不存在时只有 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TaskGoal {
    pub id: MatterId,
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
    /// 等你：有未答的介入 / `confirm`，或最近一次交回是受阻。
    Waiting,
    /// 已交回：`outcome` 说明是完成、没说做完还是没有完成。
    Returned,
    /// 没有在跑的 Run，也没有交回过。
    Idle,
    /// 会话在关闭 / 已删除。
    Archived,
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TaskListResponse {
    pub tasks: Vec<TaskSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MonitorListResponse {
    pub monitors: Vec<MonitorSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// 没主人的 `running` 回收成 `interrupted` 的。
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
    /// `provider_blocks` 只留推理块。给只画对话的客户端省流量；不带就是完整事件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean: Option<bool>,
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
    /// 无人值守的 Run 要调对外工具，等操作者确认（`docs/confirm.md`）。这个枚举标着冻结，这次是
    /// 有意的扩展。
    Confirm,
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
            InterventionKind::Confirm => {
                vec![InterventionVerdict::Approve, InterventionVerdict::Reject]
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InterventionKind::Verify => "verify",
            InterventionKind::Blocked => "blocked",
            InterventionKind::Confirm => "confirm",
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
    /// `confirm`：执行这一次对外调用。
    Approve,
    /// `confirm`：不执行，告诉模型操作者拒绝了。
    Reject,
}

impl InterventionVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            InterventionVerdict::Satisfied => "satisfied",
            InterventionVerdict::NotPerformed => "not_performed",
            InterventionVerdict::Resolve => "resolve",
            InterventionVerdict::Abandon => "abandon",
            InterventionVerdict::Approve => "approve",
            InterventionVerdict::Reject => "reject",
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
            "approve" => Some(InterventionVerdict::Approve),
            "reject" => Some(InterventionVerdict::Reject),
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
    Confirm {
        summary: InterventionSummary,
        tool: String,
        arguments: serde_json::Value,
        /// 到这一刻还没答就不执行。
        deadline: Timestamp,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionAnswerRequest {
    pub verdict: InterventionVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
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

// ---- 目标的手动触发（原 /v1/cron/{id}/run；定时并进目标，见 `protocol::matter`）----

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

// ---- /v1/memories ----

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryListQuery {
    /// **query string 里是一行文本**（`personal` / `project:<id>` / `environment:<id>` / `agent:<id>`），
    /// JSON 里是一个带 `kind` 的对象——[`MemoryScope`] 的文档说的就是这两种写法。
    ///
    /// 这里必须有一个自定义反序列化：`?scope=` 送来的是字符串，而 `MemoryScope` 是内部
    /// 标记的枚举，`serde_urlencoded` 对着它只会报 "expected internally tagged enum"。
    /// 两种写法都收，于是文档里那句往返关系才真的成立。
    #[serde(
        default,
        deserialize_with = "scope_from_text_or_object",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<MemoryScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<MemoryState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RetrievalMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 带上已归档的（`docs/goals.md` §6）。默认不带；`state = archived` 明确问时不受它限制。
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_archived: bool,
    /// 在 Run 里跑的 CLI 带上自己的会话（`KOMO_SESSION`）：Gateway 按这个会话的 Profile 放行
    /// 作用域，与自动召回同一处判断（§9.4「Agent 主动查」）；`memory = off` 的会话被拒。
    /// 不带 = 操作者终端，不按会话限制。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

/// `?scope=project:komo` 与 `{"kind":"project","project_id":"komo"}` 都收。
fn scope_from_text_or_object<'de, D>(deserializer: D) -> Result<Option<MemoryScope>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Text(String),
        Object(MemoryScope),
    }

    match Option::<Either>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Either::Object(scope)) => Ok(Some(scope)),
        Some(Either::Text(text)) if text.trim().is_empty() => Ok(None),
        Some(Either::Text(text)) => text
            .parse::<MemoryScope>()
            .map(Some)
            .map_err(D::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryListResponse {
    pub memories: Vec<MemoryItem>,
    /// 检索降级要明说（§9.4）。
    #[serde(default)]
    pub degraded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
    /// 带查询词的检索用的模式；不带查询词的清单没有。hybrid 降级时仍是 hybrid，看 `degraded`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RetrievalMode>,
    /// 检索结果逐条的两臂原始分数（§9.4 相关度门槛）：关键词臂是归一化分，对应
    /// `min_keyword_score`；向量臂是余弦，对应 `min_similarity`。不在某臂候选名单里（或那臂没跑）
    /// 就是 `None`。按 `id` 对应 `memories`；清单没有。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ArmScore>>"))]
    pub arm_scores: Vec<ArmScore>,
}

/// `GET /v1/memory-provider`：外部记忆提供方存着的条目，一页（`docs/memory.md` 附录 G.9）。只读。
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
    /// 装的是哪家（`hindsight`）；没装外部提供方是 `None`，其余字段都空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 主用模式：线索召回用的就是它；否则是影子模式，只记录不注入。
    #[serde(default)]
    pub primary: bool,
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

/// confirm / forget 都携带预期 revision；重复请求幂等（§9.6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRevisionRequest {
    pub expected_revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryDetail {
    pub memory: MemoryItem,
}

/// `POST /v1/memories`：手动记一条（§9.3「手动记一条」）。
///
/// `session` 与 `run` 要么都给、要么都不给：都给 = Agent 在这个 Run 里替用户记，证据是
/// 这个 Run 里用户说的话，记成未确认；都不给 = 操作者在终端亲口说的，直接记成已确认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryAddRequest {
    pub content: String,
    pub kind: MemoryKind,
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
    /// 使用方式（§9.2）。省略 = reference：默认 kind 是 preference，但"是偏好"不等于
    /// "是长期约定"。`convention` 要求 kind 为 preference 且带 `applies_when`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<MemoryApplication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applies_when: Option<String>,
    /// 为哪件事记的（`komo memory add --for`）：事项必须存在且未结案。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub belongs_to: Option<MatterId>,
}

/// `POST /v1/memories/{id}/classify`：操作者给指定 revision 定使用方式与条件（§9.3
/// 「存量分类」）。写成新 revision，证据与确认原样保留；规则同 add。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryClassifyRequest {
    pub expected_revision: u32,
    /// 省略 = 沿用现有使用方式（只改归属时不给）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<MemoryApplication>,
    /// 省略 = 沿用现有条件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applies_when: Option<String>,
    /// 改挂到这件事项（`classify --for <id>`）：必须存在且未结案。与 `clear_belongs_to` 互斥；
    /// 两者都不给 = 不动归属。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub belongs_to: Option<MatterId>,
    /// 清空归属（`classify --for none`）。
    #[serde(default, skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub clear_belongs_to: bool,
    /// 在 Run 里跑的 CLI 带上自己的会话：改归属要过 `memory = private / off` 的闸
    /// （`docs/goals.md` §2）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// 记下的那一条；`created = false` 是库里已有逐字相同的一条，这次只补了证据或确认。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryAddResponse {
    pub memory: MemoryItem,
    pub created: bool,
}

/// `POST /v1/memories/sweep`：按规则遗忘。`apply = false` 只预演，什么都不改。
///
/// 已确认的记忆不在任何规则的射程里：操作者亲口认过的东西，不该被"很久没用"拿掉。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySweepRequest {
    #[serde(default)]
    pub apply: bool,
    /// 入库超过这么多天、一次都没被用过的，遗忘。
    pub never_used_days: u32,
    /// 最近这么多天没被用过的，遗忘。
    pub idle_days: u32,
}

/// sweep 按哪条规则处理了一条记忆。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepRule {
    /// `valid_until` 已过。
    Expired,
    /// 入库很久、从没被用过。
    NeverUsed,
    /// 用过，但很久没再用。
    Idle,
    /// 正文提到的路径已经不在了：标 contested，不直接忘。
    MissingPath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepAction {
    pub memory: MemoryId,
    pub revision: u32,
    pub rule: SweepRule,
    /// 处理后的状态：forgotten 或 contested。
    pub to: MemoryState,
    pub content: String,
    /// 给人看的一句理由（多少天没用、哪个路径不在了）。
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySweepResponse {
    pub applied: bool,
    /// 看过多少条（active + candidate）。
    pub scanned: u64,
    pub actions: Vec<SweepAction>,
    /// 应用时失败的那些（版本冲突之类），不让一条失败拦住其余的。
    #[serde(default)]
    pub errors: Vec<String>,
}

/// `POST /v1/memory-consolidate`：离线整理（§9.8）。`apply = false` 只预演，什么都不写。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConsolidateRequest {
    /// 只整理这个作用域；不给就逐个作用域跑。
    #[serde(
        default,
        deserialize_with = "scope_from_text_or_object",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<MemoryScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<MemoryKind>,
    /// 交给模型的软提示；不改变任何授权规则。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(default)]
    pub apply: bool,
}

/// 一组里的一条：真实的 `id@revision`（编号表只活在一次模型调用里，§9.9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidateMember {
    pub memory: MemoryId,
    pub revision: u32,
}

/// 模型给出的动作（§9.8）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ConsolidateAction {
    Merge {
        keep: MemoryId,
        absorb: Vec<MemoryId>,
    },
    Supersede {
        old: MemoryId,
        by: MemoryId,
    },
    Contest {
        a: MemoryId,
        b: MemoryId,
    },
    Rereadable {
        item: MemoryId,
    },
}

/// 授权结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsolidateOutcome {
    Executed,
    /// 越权，降级成 `executed_as` 里的动作。
    Downgraded,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidateActionReport {
    pub action: ConsolidateAction,
    /// 模型给的一句理由；只进报告，不进库。
    pub reason: String,
    pub outcome: ConsolidateOutcome,
    /// 降级后实际执行的动作。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_as: Option<ConsolidateAction>,
    /// 降级或跳过的原因；"需要人看"的写在这里。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsolidateGroupStatus {
    /// 判完了（预演或执行；没有动作 = 保持原样）。
    Judged,
    /// 判定之后、写库之前组里有条目变了：整组跳过，没盖游标。
    Conflict,
    /// 模型调用或落库失败：没盖游标。
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidateGroupReport {
    pub scope: MemoryScope,
    pub members: Vec<ConsolidateMember>,
    pub actions: Vec<ConsolidateActionReport>,
    pub status: ConsolidateGroupStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 预演与执行同一种清单；不落盘。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConsolidateResponse {
    pub applied: bool,
    pub groups: Vec<ConsolidateGroupReport>,
    /// 成员自上次整理以来都没变、没调模型的组数。
    pub unchanged_groups: u32,
    /// 超过一次运行上限、留给下一次的组数。
    pub deferred_groups: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryIndexStatus {
    /// 当前向量空间的指纹来源。没有配置 embedding 时为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<EmbeddingSpace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    pub state: IndexState,
    /// 已经有当前代次向量的条目占比。
    #[serde(default)]
    pub coverage: f32,
    #[serde(default)]
    pub indexed: u64,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    /// 没有配置向量模型。
    Unconfigured,
    Building,
    Ready,
    Failed,
}

/// `POST /v1/memory-index/rebuild`：幂等提交（§13.1）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildIndexRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct RebuildIndexResponse {
    pub generation: String,
    /// 这次是不是新提交的（false = 命中了正在跑的同一个代次）。
    #[serde(default)]
    pub accepted: bool,
}

// ---- GET /v1/models ----

/// 可选模型清单里的一项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigModelsResponse {
    /// `config.toml` 与 `.env` 内容的哈希；写的时候原样带回来，对不上就 409。
    pub version: String,
    pub providers: Vec<ProviderEntry>,
    /// 只有 completion 类；embedding 等其余模型项不在这里改。
    pub models: Vec<ConfigModelEntry>,
    /// `[models] default`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// 两个文件的路径，给"去文件里改"的提示用。
    pub config_path: String,
    pub env_path: String,
    /// `type = "embedding"` 的模型项，只读（换它要重建索引，§3「Web 看 MCP 服务器与向量模型」）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<EmbeddingModelEntry>>"))]
    pub embeddings: Vec<EmbeddingModelEntry>,
    /// `[memory] embedding` 指的 alias。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_embedding: Option<String>,
}

/// 一个 embedding 模型项，文件里写着的样子。凭证只报在不在。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EmbeddingModelEntry {
    pub alias: String,
    pub model: String,
    /// 显示名（`name`）；没写就显示 alias。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    /// `env_key` 有非空值（没写 `env_key` 的本机端点也算就绪）。
    pub key_set: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u64>,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// `PUT /v1/config/model-providers/{id}`：整份写这个 provider 的几个键（没给的键删掉），
/// 表里别的键与注释不动。`Debug` 不印 `api_key` 的值。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// 这个 provider 的整份模型目录：给了就按它增改、删掉目录外原来挂在它上面的同类模型
    /// （对话 provider 管 completion，嵌入 provider 管 embedding）；省略 = 不动模型。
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

/// `PUT /v1/config/embedding-models/{alias}`：整份写这个 embedding 模型项的几个键，表里别的键
/// （`revision`、前缀等）与注释不动（§3「从 Web 加改向量模型」）。`Debug` 不印 `api_key` 的值。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EmbeddingUpsertRequest {
    pub version: String,
    /// 改名：先把这一项搬到这个新名字下，再按其余字段写。省略或同名 = 不改名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u64>,
    /// 要写进 `.env` 的 key。省略 = 不动现有的值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for EmbeddingUpsertRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddingUpsertRequest")
            .field("version", &self.version)
            .field("rename", &self.rename)
            .field("model", &self.model)
            .field("provider", &self.provider)
            .field("api_backend", &self.api_backend)
            .field("base_url", &self.base_url)
            .field("env_key", &self.env_key)
            .field("dimensions", &self.dimensions)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// `PUT /v1/config/models/{alias}`：整份写这个模型的几个键，表里别的键与注释不动。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// `PUT /v1/config/default-model`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DefaultModelRequest {
    pub version: String,
    pub alias: String,
}

/// provider 表单模型目录里的一行。`alias` 是 `[model.<alias>]` 的名字，`model` 是上游 id。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    pub dimensions: Option<u64>,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

        // 审批那一类已经删掉（`approval` 不是种类）；`approve` / `reject` 只答对外动作确认
        // （`docs/confirm.md`）。
        assert!(serde_json::from_str::<InterventionKind>(r#""approval""#).is_err());
        assert!(InterventionVerdict::Approve.allowed_for(InterventionKind::Confirm));
        assert!(!InterventionVerdict::Approve.allowed_for(InterventionKind::Blocked));
        assert!(!InterventionVerdict::Abandon.allowed_for(InterventionKind::Confirm));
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
            "y / yes 是审批的写法，已经删了；确认卡要写全 approve"
        );
        assert_eq!(
            InterventionVerdict::parse("Approve"),
            Some(InterventionVerdict::Approve)
        );
        assert_eq!(InterventionVerdict::parse("maybe"), None);
        assert_eq!(InterventionKind::Verify.as_str(), "verify");
    }

    /// `?scope=` 的两种写法都收得下——文档里那句"两种写法必须能互相还原"落到接口上。
    ///
    /// 这里用 JSON 的字符串值走**同一个**反序列化分支；真正的 query string 那一路在
    /// `komo-gateway` 的 `tests/memory` 里端到端测（kernel 不依赖 `serde_urlencoded`）。
    #[test]
    fn a_scope_arrives_either_as_text_or_as_an_object() {
        let from_text: MemoryListQuery =
            serde_json::from_str(r#"{"scope":"project:komo","state":"candidate"}"#)
                .expect("一行文本收得下");
        assert_eq!(
            from_text.scope,
            Some(MemoryScope::Project {
                project_id: "komo".into()
            })
        );
        assert_eq!(from_text.state, Some(MemoryState::Candidate));

        let from_object: MemoryListQuery =
            serde_json::from_str(r#"{"scope":{"kind":"environment","instance_id":"nas"}}"#)
                .expect("一个对象也收得下");
        assert_eq!(
            from_object.scope,
            Some(MemoryScope::Environment {
                instance_id: "nas".into()
            })
        );

        assert_eq!(
            serde_json::from_str::<MemoryListQuery>(r#"{"query":"x"}"#)
                .unwrap()
                .scope,
            None,
            "不写就是不筛"
        );
        assert!(
            serde_json::from_str::<MemoryListQuery>(r#"{"scope":"team:x"}"#).is_err(),
            "写错了要报错，不是静默不筛"
        );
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

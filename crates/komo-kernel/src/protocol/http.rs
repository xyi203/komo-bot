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

#[path = "intervention.rs"]
pub mod intervention;
pub use intervention::*;

#[path = "memory.rs"]
pub mod memory;
pub use memory::*;

#[path = "config_api.rs"]
pub mod config_api;
pub use config_api::*;

#[path = "vault.rs"]
pub mod vault;
pub use vault::*;

#[path = "bots.rs"]
pub mod bots;
pub use bots::*;

use super::config::{ConfigIssue, KeyPath, McpExposure, SourceFile};
use crate::types::ids::{CronJobId, ItemId, RequestKey, RunId, Seq, SessionId};
use crate::types::memory::MemoryScope;
use crate::types::model::{Effort, ModelPrice};
use crate::types::plan::{PlanHash, PlanSource};
use crate::types::status::{RunState, SessionState, WaitReason};

/// `skip_serializing_if` 用：布尔字段为假时线上不出现（http 与拆出去的各模块共用）。
fn is_false(value: &bool) -> bool {
    !*value
}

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
    /// 经内置的 Tailscale 进来、账号与 Komo 登录的那个一致（没有登录状态可退）。
    Tailscale,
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
    /// 滑动续期，7 天没用就失效；`None` = 不过期（旧版本签发、之后没再用过的设备令牌）。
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

/// `POST /auth/device/token` 的请求体：用设备登录回跳带回来的一次性授权码换设备令牌。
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

// ---- /v1/tailscale：手机经 Tailscale 访问（docs/komo_bot.md §13.1） ----

/// 内置的 Tailscale 走到了哪一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TailscalePhase {
    Off,
    /// 安装里没有带上 `komo-tailscale`。
    Missing,
    /// 正在启动或连接。
    Starting,
    /// 等用户在 `action_url` 登录。登录过期了也会回到这里。
    SignIn,
    /// 登录了，等 tailnet 的管理员批准这台设备。
    Approval,
    /// 等用户在 `action_url` 给 tailnet 开启 HTTPS；开了会自己接着走。
    Https,
    /// 正在办 https 证书；`message` 是上一次没办成的原因。
    Certificate,
    /// 可以用了，地址是 `url`。
    Ready,
    /// 出错了，原因在 `message`，后台会接着重试。
    Failed,
}

/// `/v1/tailscale` 的响应：`GET` 看状态，`PUT`（请求体是 [`EnabledRequest`]）开关，`DELETE` 退出登录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TailscaleStatus {
    pub phase: TailscalePhase,
    pub enabled: bool,
    /// 可以用时，别的设备打开的地址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Komo 登录的账号，只有它的设备能进来。关着时是上次登录的那个；没登录过就没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// 这一步要用户打开的网页。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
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

/// `GET /v1/tasks` 的 query。分页同 [`SessionListQuery`]：不带 `limit` 就是全部。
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
    /// 只要带着这个目标的键的任务。目标不必还存在：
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

/// 任务现在的状态（读出来的，不落库）。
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

/// 任务从哪来：区分三种会话（cron 以任务说明为准算任务）。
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
    /// 还在跑的后台作业数。
    pub jobs: u32,
    /// 带着的目标（"这件事是为这个目标做的"）；只用于找回与显示。目标已结案仍在列。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<TaskGoal>>"))]
    pub goals: Vec<TaskGoal>,
    /// 这段 worker 会话里最后一句话（截断过，同对话行的 `lastMessage`）。只有 `GET /v1/bots/{id}/activity`
    /// 的 `workers` 填（侧栏 worker 行的预览）；别的清单与老 Gateway 缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    /// 在跑的 worker 最近一步在做什么（那次脚本的说明，如「跑测试」）。只有回执
    /// （`GET /v1/sessions/{id}/receipts`）填；别的清单与老 Gateway 缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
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
    /// 这个会话里还在跑的后台作业，每项 `#句柄「标题」`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<String>,
    /// 命中的消息条数。
    pub matches: u32,
    /// 最近几条命中的片段（`用户：…` / `助手：…` / `工具 bash：…`），新的在前。
    pub snippets: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchResponse {
    pub hits: Vec<SessionSearchHit>,
}

/// `GET /v1/bg` 的 query（`komo bg list`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobListQuery {
    /// 带上已结束的（登记里留着的最近几十条）；默认只列还在跑的。
    #[serde(default)]
    pub all: bool,
}

/// 一个后台作业（转后台的 `bash` 命令或让出的 codemode 脚本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct JobSummary {
    /// 短号（`komo bg stop` 用它）。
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
    /// 命令的开头一段。
    pub command: String,
    /// 是让出的 codemode 脚本（不是转后台的 `bash` 命令）。
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub script: bool,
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
    /// 结束时交回的那条消息，留末尾约 2000 字；旧登记、被停掉的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// 结束消息交回挂它的会话了没有；旧登记、没结束的为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct JobListResponse {
    pub jobs: Vec<JobSummary>,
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

//! /v1/config：配置检查、重载、模型与供应商、设置、环境变量、MCP 的线上类型（不含 `protocol::config` 里的快照类型）。
//!
//! 从 `http.rs` 按职责拆出，纯移动；类型仍经 `protocol::http::*` 重导出，路径不变。

use super::*;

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

/// 配置校验里一个 completion alias 的上下文窗口。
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
    /// `config.toml` 与服务密钥内容的哈希；写的时候原样带回来，对不上就 409。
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
    /// 要存下的 key。省略 = 不动现有的值。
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
    /// 存过这一项。没有的是配置引用了却缺的名字。
    pub in_file: bool,
    /// 存着的或进程环境里有非空值。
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

/// 一台服务器连不上的原因：种类由客户端按界面语言说成人话，`reason` 是服务方或系统的原话（不翻译）。
/// `Display` 是给日志与模型看的一句中文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct McpIssue {
    pub kind: McpIssueKind,
    /// 服务器回的 HTTP 状态码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// 原话，已截短；`missing_secret` 时是密钥的名字。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 原话里的第一个 https 链接（例如去哪里启用这个 API）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum McpIssueKind {
    /// 配置里点名的密钥没存过。
    MissingSecret,
    /// 本机进程起不来。
    Spawn,
    /// 网络上到不了：域名解析不了、连接被拒。
    Unreachable,
    Timeout,
    /// 403：认得出你是谁，但不让用。
    Forbidden,
    /// 别的 HTTP 错误状态。
    Http,
    /// OAuth 凭证用不了（不是"还没登录"，那个是 `needs_auth` 状态）。
    Auth,
    Other,
}

impl std::fmt::Display for McpIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let status = self.status.map(|status| format!("（HTTP {status}）"));
        let status = status.as_deref().unwrap_or_default();
        match self.kind {
            McpIssueKind::MissingSecret => f.write_str("没有存过密钥")?,
            McpIssueKind::Spawn => f.write_str("程序起不来")?,
            McpIssueKind::Unreachable => f.write_str("连不到服务器")?,
            McpIssueKind::Timeout => f.write_str("等太久没连上")?,
            McpIssueKind::Forbidden => write!(f, "服务器拒绝访问{status}")?,
            McpIssueKind::Http => write!(f, "服务器返回错误{status}")?,
            McpIssueKind::Auth => f.write_str("登录凭证用不了")?,
            McpIssueKind::Other => f.write_str("连接没成功")?,
        }
        match (&self.reason, self.kind) {
            (Some(reason), _) => write!(f, "：{reason}"),
            (None, McpIssueKind::Forbidden) => {
                f.write_str("，没说原因；多半是服务没启用，或账号没有权限")
            }
            (None, _) => Ok(()),
        }
    }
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
    /// 只归一个 bot 用的那一份：哪个 bot、是哪个应用（`name` 带着 bot 的标识）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub state: McpServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// `failed` 时的原因，拆开给客户端按界面语言显示；`detail` 是同一件事的一句中文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<McpIssue>,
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
    /// 服务器给人看的名字；没给就由客户端把 `name` 写成人话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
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
    /// 只是查看：操作者写进了 `read_only`，或服务器自己这么标。没标的算会修改。
    #[serde(default)]
    pub reads: bool,
    #[serde(default)]
    pub permission: ToolPermission,
}

/// 应用里的一个工具，Bot 能不能直接用（`docs/confirm.md` §1）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ToolPermission {
    /// 直接做，有风险也不问。
    Allow,
    /// 有风险的先问（默认）。
    #[default]
    Risky,
    /// 每次先问。
    Ask,
    /// 不许用。
    Off,
}

/// `PUT /v1/mcp/{name}/permissions`：这几个工具都改成这一档。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ToolPermissionRequest {
    pub tools: Vec<String>,
    pub permission: ToolPermission,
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
    /// 配置里整台关着（`enabled = false`，`PUT /v1/mcp/{name}`）：不连接、工具不挂，重启后仍是这样。
    Disabled,
}

/// `PUT /v1/mcp/{name}`、`PUT /v1/skills/{name}` 的请求体：开或关。
/// 不带 `version`——一项开关，重复写同一个值无害（MCP 的写 `config.toml`，与别的设置同一把锁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EnabledRequest {
    pub enabled: bool,
}

/// `GET /v1/acp`：能把活交出去的外部 agent（`docs/acp.md` §1），也是改完之后的回应。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AcpAgentsResponse {
    pub agents: Vec<AcpAgentView>,
}

/// 一个外部 agent：配置里的，加上这台机器上装了、还没写进配置的常见几个。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AcpAgentView {
    pub name: String,
    /// 整条启动命令，带参数。
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub env: Vec<String>,
    /// 放进 Bot 模型菜单的、它自己的模型编号。
    pub models: Vec<String>,
    pub enabled: bool,
    /// 在跑 Gateway 的机器上找得到它的命令。
    pub installed: bool,
    /// 写进配置了；`false` 是自动认出来的。
    pub configured: bool,
}

/// `PUT /v1/acp/{name}`：加一个或者改几项，没带的不动。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
#[serde(deny_unknown_fields)]
pub struct AcpAgentRequest {
    /// 整条启动命令；有空格的参数加引号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// 空串 = 删掉说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 带进子进程的变量名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// `POST /v1/acp/{name}/check`：真的起一次，看它会不会说 ACP、登录了没有。`problem` 没有就是能用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct AcpCheckResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// 它报的模型编号；不报的是空的。
    #[serde(default)]
    pub models: Vec<String>,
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

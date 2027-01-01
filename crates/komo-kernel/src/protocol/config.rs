//! `ConfigSnapshot`：config.toml + .env 解析出来的**一份完整快照**（§3）。
//!
//! `policy.toml` 在 2026-10-11 删掉 Policy 之后不再读；文件还在时由 runtime 报一句
//! "已不再使用"，不静默忽略（D13）。
//!
//! 进程里只有一个 `Arc<ConfigSnapshot>`，热重载时原子替换。读配置的地方按用途读当前
//! 快照、不缓存——名单改完下一条消息就按新名单判。
//!
//! 两条性质写在类型里：
//!
//! - **凭证不进快照**。只有 `api_key_env`（变量名）和 [`ConfigSnapshot::credentials`]
//!   里的指纹（值的哈希）。指纹让"凭证变了 → 换掉对应的 LlmClient"判断得出来，而
//!   重载日志仍然只出键名（§3 第 3 步）。
//! - **只在启动时生效的键单独成一个结构**（[`StartOnly`]）。改了它们，重载照常完成
//!   其余部分，然后明确报告"以下键需要 `komo gateway restart`"——不静默忽略，也不假
//!   装已生效。

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::projection::{DecayPolicy, ProjectionContext};
use crate::types::agent::AgentConfig;
use crate::types::digest::ContentHash;
use crate::types::model::{ModelCatalog, ModelConfig};

/// 一个配置键的路径，例如 `model.model`。**只有键名，没有值。**
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(transparent)]
pub struct KeyPath(String);

impl KeyPath {
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn child(&self, segment: &str) -> Self {
        if self.0.is_empty() {
            Self(segment.to_string())
        } else {
            Self(format!("{}.{segment}", self.0))
        }
    }
}

impl fmt::Display for KeyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 改了要重启 Gateway 才生效的那一小组键（§3 第 4 步）。
///
/// MCP 服务器不在这里：增删改热重载时就连上 / 断开（`docs/mcp.md` §2.2），见
/// [`ConfigSnapshot::mcp`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartOnly {
    /// 数据目录 / `KOMO_HOME`。
    pub data_dir: PathBuf,
    /// 监听地址与端口。
    pub listen: String,
    pub db_path: PathBuf,
    /// `[telemetry] otlp_endpoint`：OTLP/HTTP 端点。`None` = 不上报（docs/observability.md §4）。
    #[serde(default)]
    pub otlp_endpoint: Option<String>,
    /// `[web] dir`：网页壳的静态文件目录（`docs/clients.md` D5）。`None` = 没配，Gateway 退到二进制旁的 `web/`。
    #[serde(default)]
    pub web_dir: Option<PathBuf>,
    /// `[gateway] trusted_hosts`：除回环与监听地址外还接受哪些 `Host`（经反向代理 / 隧道访问时填域名）。
    #[serde(default)]
    pub trusted_hosts: Vec<String>,
    /// `[auth.oidc]`：网页登录接的 OIDC 身份提供方（`docs/redesign.md` §2.9）。`None` = 没配登录：
    /// 网页没法登录，命令行仍用本机令牌（`runtime/gateway.json`）。
    #[serde(default)]
    pub oidc: Option<OidcConfig>,
    /// `[auth.google]`：登录页上与 `oidc` 并列的「用 Google 登录」。公开地址与 `oidc` 相同，只在它配了时才有。
    #[serde(default)]
    pub google: Option<OidcConfig>,
    /// `[easytier] enabled`：手机 App 登录后和这台 Gateway 直连（`docs/clients.md` §5.2）。
    #[serde(default)]
    pub easytier: bool,
    /// `[web] serve`：Gateway 是否托管网页静态文件（默认 `true`）。网页单独发布时关掉：Gateway 只剩
    /// `/v1/**`、`/auth/**`、`/healthz`，其余路径 404（`docs/redesign.md` §2.9、`docs/deploy.md`）。
    #[serde(default = "default_true")]
    pub web_serve: bool,
    /// `[push]`：浏览器推送（`docs/redesign.md` §1.8）。
    #[serde(default)]
    pub push: PushConfig,
    /// `[telegram]`：网页进不去时的备用入口（`docs/telegram.md`）。`None` = 没配。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram: Option<TelegramConfig>,
    /// `[memory.hindsight]`：记忆服务（`docs/lean.md` §5）。`None` = 没配，记忆功能关闭。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hindsight: Option<HindsightConfig>,
}

/// `.env` 里放 Hindsight 召回重排分数下限的变量名。
pub const HINDSIGHT_MIN_RERANKER_ENV: &str = "KOMO_HINDSIGHT_MIN_RERANKER";
/// 没设时的下限。不设下限时它总把预算填满，无关问题也回二三十条；实测（本地 cross-encoder）
/// 相关查询头部 ≥ 0.94、无关查询最高 ≤ 0.06。
pub const DEFAULT_HINDSIGHT_MIN_RERANKER: f64 = 0.3;

/// `[memory.hindsight]`：接一个自建的 Hindsight 服务（vectorize-io/hindsight）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HindsightConfig {
    /// 服务地址，如 `http://localhost:8888`。
    pub url: String,
    /// 记忆库（bank）名；不存在时第一次写入前建。
    pub bank: String,
    /// 召回结果的重排分数（归一化 0–1）下限，低于它的不返回；来自 `.env` 的
    /// [`HINDSIGHT_MIN_RERANKER_ENV`]。
    #[serde(default = "default_hindsight_min_reranker")]
    pub min_reranker: f64,
}

fn default_hindsight_min_reranker() -> f64 {
    DEFAULT_HINDSIGHT_MIN_RERANKER
}

/// `.env` 里放 Telegram bot token 的默认变量名。
pub const DEFAULT_TELEGRAM_TOKEN_ENV: &str = "KOMO_TELEGRAM_BOT_TOKEN";

/// `[telegram]`：一个 bot、一个操作者（`docs/telegram.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramConfig {
    /// 操作者的 Telegram 用户 id：只认这个人的私聊，别人发来的一律不理。
    pub operator: i64,
    /// `.env` 里放 bot token 的变量名（默认 [`DEFAULT_TELEGRAM_TOKEN_ENV`]）。
    pub token_env: String,
    /// Bot API 端点；`None` = 官方 `https://api.telegram.org`。自建代理或测试时改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

fn default_true() -> bool {
    true
}

/// `[push]`：Web Push 的总开关与 VAPID `subject`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushConfig {
    /// 总开关，默认开。关了：接口仍在（网页照常订阅），但服务端什么都不发。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// VAPID 的 `sub`（RFC 8292 §2.1）：`mailto:` 或 `https:` 地址，推送服务出问题时联系你。
    /// 省略 = 用 `[auth.oidc] public_url`；两个都没有就不发。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

impl Default for PushConfig {
    fn default() -> Self {
        PushConfig {
            enabled: true,
            subject: None,
        }
    }
}

/// `[auth.oidc]` 的默认客户端密钥变量名。
pub const DEFAULT_OIDC_SECRET_ENV: &str = "KOMO_OIDC_CLIENT_SECRET";

/// `[auth.google]` 的默认客户端密钥变量名。
pub const DEFAULT_GOOGLE_SECRET_ENV: &str = "KOMO_GOOGLE_CLIENT_SECRET";
/// Google 的签发方地址。
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";

/// OIDC 登录配置（只有变量名，没有密钥的值：值在 `.env`，见 [`OidcConfig::client_secret_env`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcConfig {
    /// 登录按钮上写的名字。
    #[serde(default)]
    pub name: String,
    /// 签发方地址；按它的 `/.well-known/openid-configuration` 发现各端点，不写死任何提供方的路径。
    pub issuer: String,
    pub client_id: String,
    /// 客户端密钥放在 `.env` 的哪个变量里（默认 [`DEFAULT_OIDC_SECRET_ENV`]）。变量没有值就按
    /// 公开客户端（只靠 PKCE）去换令牌。
    pub client_secret_env: String,
    /// 允许登录的 `sub`。与 `allowed_emails` 任一命中即放行；两个都空是配置错误。
    #[serde(default)]
    pub allowed_subjects: Vec<String>,
    /// 允许登录的邮箱（小写比较；提供方明确说 `email_verified = false` 的不算）。
    #[serde(default)]
    pub allowed_emails: Vec<String>,
    /// 这台 Gateway 的公开地址（`https://komo.example.com`）：回调地址由它拼成
    /// `<public_url>/auth/callback`，Pocket ID 那边的回调要填同一个值。
    /// Telegram 链接、推送 subject、MCP 授权回调只用这一个。
    pub public_url: String,
    /// 另外几个能登录的入口（如内网地址）。从哪个入口发起登录，就回调到哪个入口，
    /// 每个的 `<地址>/auth/callback` 都要在提供方登记。
    #[serde(default)]
    pub extra_public_urls: Vec<String>,
}

impl OidcConfig {
    /// 所有公开地址，主地址在前。
    pub fn public_urls(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.public_url.as_str())
            .chain(self.extra_public_urls.iter().map(String::as_str))
    }

    /// 请求的 `Host` 对上哪个公开地址就用哪个；对不上（经隧道 Host 被改写、直连内网地址）用主地址。
    /// 只比主机名、不比端口，与 Gateway 的 Host 校验一致。
    pub fn public_url_for_host(&self, host: Option<&str>) -> &str {
        let Some(host) = host.map(hostname).filter(|host| !host.is_empty()) else {
            return &self.public_url;
        };
        self.public_urls()
            .find(|url| {
                url.split_once("://")
                    .is_some_and(|(_, authority)| hostname(authority.trim_end_matches('/')) == host)
            })
            .unwrap_or(&self.public_url)
    }

    /// 某个公开地址在提供方登记的回调地址。
    pub fn callback_url(public_url: &str) -> String {
        format!("{}/auth/callback", public_url.trim_end_matches('/'))
    }
}

/// `主机[:端口]` → 小写主机名（去端口、去 IPv6 方括号、去结尾的点）。
fn hostname(authority: &str) -> String {
    let raw = authority.trim();
    let name = if let Some(rest) = raw.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        match raw.rsplit_once(':') {
            Some((host, port))
                if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) =>
            {
                host
            }
            _ => raw,
        }
    };
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// 一个能把活交出去的外部 agent（`docs/acp.md`）：`command` 起来之后在 stdio 上说 ACP。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgentConfig {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// 带进子进程的变量名，值在 `.env` 里。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// 一句话说清它擅长什么，给 Bot 挑的时候看。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 用它驱动 Bot 时能选的模型，写它自己的模型编号；它的默认模型总能选，不用写。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// 关着的留着配置，Bot 用不了。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

/// 一个 MCP 服务器（`docs/mcp.md`）。凭证不在这里：`env` / `bearer_token_env` 写的是
/// `.env` 里的变量名。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub transport: McpTransport,
    /// 挂哪些工具。`None` = 服务器列出的全部。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// 操作者认定为只读的工具：中断后可以重做（`SafeReread`）；codemode 的 MCP 准入不取决于此声明。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only: Vec<String>,
    /// 一句话说清这台服务器干什么，进系统提示的服务器段。没写就用服务器 instructions 的第一行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 模型怎么够到这台服务器的工具（`docs/mcp.md` §3）。
    #[serde(default, skip_serializing_if = "McpExposure::is_default")]
    pub exposure: McpExposure,
    /// 按工具覆盖 `exposure`：键是服务器上的工具原名，或带 `*` 的模式。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_exposure: BTreeMap<String, McpExposure>,
    /// 操作者认定为"对外"的工具（原名或带 `*` 的模式）：无人值守的 Run 调它先发确认卡
    /// （`docs/confirm.md`）。同 `read_only`，不信服务器自报。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outward: Vec<String>,
    /// 整台关闭（设置页的开关，持久）：不连接，工具不进模型的工具表；重新打开才连。默认开。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// 单独关掉的工具（服务器上的原名，不含通配）：不进模型的工具表，也调不了。比 `tools` 白名单
    /// 晚一层——白名单决定"有哪些"，这里决定"哪些先关着"。改它不重连服务器。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// 某个 bot 单独连的那一份（`docs/mcp.md` §2.11）；不在配置文件里写，由 `bot.toml` 的 `own_apps` 派生。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<OwnApp>,
}

/// 一个 bot 自己连的应用：是哪个应用、归哪个 bot。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnApp {
    pub app: String,
    pub bot: String,
}

/// bot 标识取末尾几位接在应用名后面。
const OWN_TAG: usize = 12;

/// 某个 bot 自己连的那一份叫什么：登录文件、工具名、回调地址都按它分开。
pub fn own_app_name(app: &str, bot: &str) -> String {
    let id: Vec<char> = bot.chars().filter(char::is_ascii_alphanumeric).collect();
    let tag: String = id[id.len().saturating_sub(OWN_TAG)..].iter().collect();
    format!("{app}_{tag}")
}

/// 是哪个应用：bot 自己连的那一份去掉末尾的标识。
pub fn app_of(server: &str) -> &str {
    match server.rsplit_once('_') {
        Some((app, tag))
            if !app.is_empty()
                && tag.len() == OWN_TAG
                && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
        {
            app
        }
        _ => server,
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

/// MCP 工具给模型的方式（照 pi 的 `exposure`，没有 `deferred`：komo 没有 `tool_search`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum McpExposure {
    /// 不声明给模型，只在 codemode 脚本里调。
    #[default]
    Codemode,
    /// 像内置工具一样声明给模型，脚本里也能调。
    Direct,
    /// 不挂：哪里都调不到。
    Hidden,
}

impl McpExposure {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl McpServerConfig {
    /// 在网页上登录的应用：换个账号再登一次就是另一份连接。
    pub fn signs_in(&self) -> bool {
        matches!(
            self.transport,
            McpTransport::Http { oauth: true, .. } | McpTransport::Outlook { .. }
        )
    }

    /// 一个工具实际的 exposure：`tool_exposure` 里的原名优先；其次是匹配的模式，字面部分最长的
    /// 那条赢（一样长按键的字典序）；都不中就是服务器的 `exposure`。
    ///
    /// pi 是"第一条匹配的模式赢"，靠 JSON 的键序；TOML 表读进来不保序，所以这里换成最具体的赢。
    pub fn exposure_of(&self, tool: &str) -> McpExposure {
        if let Some(exposure) = self.tool_exposure.get(tool) {
            return *exposure;
        }
        self.tool_exposure
            .iter()
            .filter(|(pattern, _)| pattern.contains('*') && glob_matches(pattern, tool))
            .max_by(|(a, _), (b, _)| {
                let literal = |p: &str| p.chars().filter(|c| *c != '*').count();
                literal(a).cmp(&literal(b)).then_with(|| b.cmp(a))
            })
            .map(|(_, exposure)| *exposure)
            .unwrap_or(self.exposure)
    }

    /// 这个工具（服务器上的原名）是否声明为对外：`outward` 里有原名，或有一条模式匹配它。
    pub fn outward_of(&self, tool: &str) -> bool {
        self.outward.iter().any(|pattern| {
            pattern == tool || (pattern.contains('*') && glob_matches(pattern, tool))
        })
    }
}

/// `*` 匹配任意个字符，其余字面相等。
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let [first, middle @ .., last] = parts.as_slice() else {
        return pattern == text;
    };
    if !text.starts_with(first) {
        return false;
    }
    let mut rest = &text[first.len()..];
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTransport {
    /// 起一个子进程，走 stdin / stdout。
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// 从 `.env` 带进子进程的变量名。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env: Vec<String>,
    },
    /// Streamable HTTP。
    Http {
        url: String,
        /// `Authorization: Bearer` 用的 `.env` 变量名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bearer_token_env: Option<String>,
        /// 走 MCP 的 OAuth（授权码 + PKCE）：token 由网页登录写进
        /// 数据目录，不在 `.env`。与 `bearer_token_env` 互斥。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        oauth: bool,
        /// 在授权服务器上预先登记好的客户端；没有就动态注册。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth_client: Option<McpOauthClient>,
        /// 登录时要的权限；空 = 服务器声明的全部。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        oauth_scopes: Vec<String>,
    },
    /// komo 自带的 Outlook 邮箱（`docs/mcp.md` §2.10）：在 Gateway 进程内跑，网页登录。
    Outlook {
        client: McpOauthClient,
        /// 微软的租户：`consumers` 是个人账号。
        tenant: String,
    },
}

/// 操作者在授权服务器上登记的 OAuth 客户端（Google、Slack 这类不支持动态注册的要它）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOauthClient {
    pub id: String,
    /// client secret 的 `.env` 变量名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_env: Option<String>,
}

/// `[memory]`（§13.3）：记忆整个交给 Hindsight（`[memory.hindsight]`，在 [`StartOnly`] 里），这里只剩 retain 泵的节奏。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// 会话空闲多久之后才把窗口交给 Hindsight（`docs/lean.md` §5.4）。文件里写 `extract_idle = "10m"`，
    /// 快照里是秒。
    #[serde(default = "default_extract_idle_secs")]
    pub extract_idle_secs: u64,
}

impl MemoryConfig {
    /// `extract_idle` 省略时的默认秒数。
    pub fn default_idle_secs() -> u64 {
        default_extract_idle_secs()
    }
}

fn default_extract_idle_secs() -> u64 {
    600
}

/// `[execution]`：Gateway 设置的执行预算（§6）。
///
/// **它是热生效的**：读者每用一次就读一次当前快照（§3），改完配置新起的 Run 就用新值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionConfig {
    /// 交给模型的工具结果正文字节上限。**完整输出永远在 `output.json` 里**，这里限的是
    /// 投影给模型看多少（§8.3）。只能往小调：超过 30 KiB 按 30 KiB 算（`config check` 报警告）。
    #[serde(default = "default_model_result_bytes")]
    pub model_result_bytes: usize,
    /// 单次工具调用的活动执行时限（秒）。工具自己的超时（如 bash 的 `timeout_secs`）
    /// 会被收紧到它以内，所以到点时是工具自己杀进程、报超时，而不是执行器丢下一个结果不明。
    /// TUI 的 `!` 命令整个用它当时限（会转后台，不用 `bash` 默认的 120 秒）。
    #[serde(default = "default_call_timeout_secs")]
    pub call_timeout_secs: u64,
    /// 对话会话里的 `bash` 跑过这么久还没完，就自动转到后台（`docs/background-tasks.md` §7）。
    /// 0 = 不转。任务会话与 Cron 的 Run 不受它管。
    #[serde(default = "default_detach_after_secs")]
    pub detach_after_secs: u64,
    /// 投影超过这么多字节的结果，完整给过 `decay_full_sends` 次之后换成首尾摘录（§8.3）。
    /// 0 = 不衰减。
    #[serde(default = "default_decay_threshold_bytes")]
    pub decay_threshold_bytes: usize,
    #[serde(default = "default_decay_full_sends")]
    pub decay_full_sends: u32,
    #[serde(default = "default_decay_head_bytes")]
    pub decay_head_bytes: usize,
    #[serde(default = "default_decay_tail_bytes")]
    pub decay_tail_bytes: usize,
    /// `codemode` 的 `timeout_s` 上限（秒），home 会话（含 Cron）用这个。到点杀进程组，不转后台。
    #[serde(default = "default_script_timeout_max_secs")]
    pub script_timeout_max_secs: u64,
    /// 同上，worker（任务）会话用这个：worker 没人在等，阻塞跑久一点。
    #[serde(default = "default_worker_script_timeout_max_secs")]
    pub worker_script_timeout_max_secs: u64,
    /// 后台运行的隐藏会话（每次主动看看、每次定时运行）保留几天，到期逻辑删除（`docs/redesign-product.md` §5）。
    /// 0 = 不删。只管新建时带 `auto_delete` 的；存量迁移成隐藏的不删。
    #[serde(default = "default_hidden_run_retention_days")]
    pub hidden_run_retention_days: u32,
    /// 已交回的 worker 在侧栏与清单里留几天，到期自动归档（与网页「归档」同一条路，能取消归档）。从最近一次
    /// 交回或说话算起；还在跑、在等你、挂着监听、从没交回过的不动。0 = 不自动归档。
    #[serde(default = "default_worker_retention_days")]
    pub worker_retention_days: u32,
    /// 定时任务每次运行最多跑几轮模型，到了就停下并报告；任务自己写了轮数以它为准。没人看着的一轮
    /// 转圈会一直花钱。0 = 不限。对话与 worker 不受它管。
    #[serde(default = "default_cron_max_rounds")]
    pub cron_max_rounds: u32,
    /// 写代码的任务（`task.start` 的 `cwd` / `--worktree`）在沙箱里跑（`docs/sandbox.md`）。起不来时任务
    /// 报错，不会改成不隔离地跑；没有 bwrap 的机器（macOS）要用就显式关掉。
    #[serde(default = "default_task_sandbox")]
    pub task_sandbox: bool,
    /// 沙箱里除内置名单外还能连的主机名（只有 HTTPS）；`*.example.com` 是它的所有子域名。
    #[serde(default)]
    pub task_hosts: Vec<String>,
    /// 沙箱里一条命令（连同它起的进程）最多用多少内存（MiB）、几个 CPU 核。0 = 不限。
    #[serde(default = "default_task_memory_mib")]
    pub task_memory_mib: u64,
    #[serde(default = "default_task_cpus")]
    pub task_cpus: u32,
}

impl ExecutionConfig {
    /// 这份配置给出的投影设置。受理 Run 时冻结进 `RunSnapshot`（§6.2）。
    pub fn projection(&self) -> ProjectionContext {
        ProjectionContext {
            model_result_bytes: self.model_result_bytes,
            decay: (self.decay_threshold_bytes > 0).then_some(DecayPolicy {
                threshold_bytes: self.decay_threshold_bytes,
                full_sends: self.decay_full_sends,
                head_bytes: self.decay_head_bytes,
                tail_bytes: self.decay_tail_bytes,
            }),
        }
    }
}

pub const DEFAULT_DECAY_THRESHOLD_BYTES: usize = 4096;
pub const DEFAULT_DECAY_FULL_SENDS: u32 = 2;
pub const DEFAULT_DECAY_HEAD_BYTES: usize = 2048;
pub const DEFAULT_DECAY_TAIL_BYTES: usize = 1536;

fn default_decay_threshold_bytes() -> usize {
    DEFAULT_DECAY_THRESHOLD_BYTES
}

fn default_decay_full_sends() -> u32 {
    DEFAULT_DECAY_FULL_SENDS
}

fn default_decay_head_bytes() -> usize {
    DEFAULT_DECAY_HEAD_BYTES
}

fn default_decay_tail_bytes() -> usize {
    DEFAULT_DECAY_TAIL_BYTES
}

/// 一次 `cargo build --release` 这种量级的命令要能跑完。
pub const DEFAULT_CALL_TIMEOUT_SECS: u64 = 1800;

fn default_call_timeout_secs() -> u64 {
    DEFAULT_CALL_TIMEOUT_SECS
}

pub const DEFAULT_DETACH_AFTER_SECS: u64 = 120;

/// home 会话的脚本上限：10 分钟（`docs/lean.md` §2.1）。
pub const DEFAULT_SCRIPT_TIMEOUT_MAX_SECS: u64 = 600;
/// worker 会话的脚本上限：2 小时。
pub const DEFAULT_WORKER_SCRIPT_TIMEOUT_MAX_SECS: u64 = 7200;

fn default_script_timeout_max_secs() -> u64 {
    DEFAULT_SCRIPT_TIMEOUT_MAX_SECS
}

fn default_worker_script_timeout_max_secs() -> u64 {
    DEFAULT_WORKER_SCRIPT_TIMEOUT_MAX_SECS
}

pub const DEFAULT_HIDDEN_RUN_RETENTION_DAYS: u32 = 14;

fn default_hidden_run_retention_days() -> u32 {
    DEFAULT_HIDDEN_RUN_RETENTION_DAYS
}

pub const DEFAULT_WORKER_RETENTION_DAYS: u32 = 3;

fn default_worker_retention_days() -> u32 {
    DEFAULT_WORKER_RETENTION_DAYS
}

pub const DEFAULT_CRON_MAX_ROUNDS: u32 = 100;

fn default_cron_max_rounds() -> u32 {
    DEFAULT_CRON_MAX_ROUNDS
}

pub const DEFAULT_TASK_MEMORY_MIB: u64 = 4096;
pub const DEFAULT_TASK_CPUS: u32 = 4;

fn default_task_sandbox() -> bool {
    true
}

fn default_task_memory_mib() -> u64 {
    DEFAULT_TASK_MEMORY_MIB
}

fn default_task_cpus() -> u32 {
    DEFAULT_TASK_CPUS
}

fn default_detach_after_secs() -> u64 {
    DEFAULT_DETACH_AFTER_SECS
}

fn default_model_result_bytes() -> usize {
    komo_kernel_model_result_bytes()
}

/// 默认值只有一处：真正渲染投影的那个常量。
fn komo_kernel_model_result_bytes() -> usize {
    crate::projection::DEFAULT_MODEL_RESULT_BYTES
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            model_result_bytes: default_model_result_bytes(),
            call_timeout_secs: DEFAULT_CALL_TIMEOUT_SECS,
            detach_after_secs: DEFAULT_DETACH_AFTER_SECS,
            decay_threshold_bytes: DEFAULT_DECAY_THRESHOLD_BYTES,
            decay_full_sends: DEFAULT_DECAY_FULL_SENDS,
            decay_head_bytes: DEFAULT_DECAY_HEAD_BYTES,
            decay_tail_bytes: DEFAULT_DECAY_TAIL_BYTES,
            script_timeout_max_secs: DEFAULT_SCRIPT_TIMEOUT_MAX_SECS,
            worker_script_timeout_max_secs: DEFAULT_WORKER_SCRIPT_TIMEOUT_MAX_SECS,
            hidden_run_retention_days: DEFAULT_HIDDEN_RUN_RETENTION_DAYS,
            worker_retention_days: DEFAULT_WORKER_RETENTION_DAYS,
            cron_max_rounds: DEFAULT_CRON_MAX_ROUNDS,
            task_sandbox: true,
            task_hosts: Vec::new(),
            task_memory_mib: DEFAULT_TASK_MEMORY_MIB,
            task_cpus: DEFAULT_TASK_CPUS,
        }
    }
}

/// `[compaction]`：在线上下文压缩（§6）。默认开：对话长了自己收拾，不用人记得去打开。
///
/// 主会话空闲时可提前压缩。请求时另有窗口保护（上下文到窗口的 `window_ratio` 与
/// `max_context_tokens` 先到的那个）与超长（不看这里的开关）。每到一次决策就读当前快照，不随 Run
/// 冻结：决定本身连同全部中间量记进 `context.compacted`，回放只认那条事件，不重算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionConfig {
    #[serde(default = "default_compaction_enabled")]
    pub enabled: bool,
    /// 主会话空闲多久才尝试提前压缩。0 关闭空闲压缩。
    #[serde(default = "default_idle_secs")]
    pub idle_secs: u64,
    /// 空闲压缩的软阈值。硬阈值更低时以硬阈值为准。
    #[serde(default = "default_idle_context_tokens")]
    pub idle_context_tokens: u64,
    /// 切点之后至少原样保留这么多 token 的近期轮次。
    #[serde(default = "default_keep_recent_tokens")]
    pub keep_recent_tokens: u64,
    /// 窗口保护的比例：上下文到模型窗口的这一成就按"贴着窗口"处理。
    #[serde(default = "default_window_ratio")]
    pub window_ratio: f64,
    /// 上下文到这么多 token 就按"贴着窗口"处理（与模型窗口乘 `window_ratio` 取先到的
    /// 那个）。1M 窗口的模型要到 85 万才贴窗口，压缩又只在贴着窗口时发生。
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: u64,
    /// 摘要本身的 token 估计。
    #[serde(default = "default_memo_token_estimate")]
    pub memo_token_estimate: u64,
    /// worker（任务会话）的上下文预算：到了就压缩，与 `max_context_tokens` 取小的那个；
    /// **不看 `enabled`**——worker 一跑几小时，每次请求都带着整段上下文（10-31 一个 worker
    /// 平均每次请求 292k、11 小时 68.7M）。0 = 不单独设，worker 跟主会话一样。
    #[serde(default = "default_worker_max_context_tokens")]
    pub worker_max_context_tokens: u64,
}

impl CompactionConfig {
    /// 判"贴着窗口"用的阈值（[`crate::compaction::threshold`]）。
    pub fn threshold(&self, model_window: Option<u64>) -> u64 {
        crate::compaction::threshold(model_window, self.max_context_tokens, self.window_ratio)
    }
}

fn default_idle_secs() -> u64 {
    300
}

fn default_compaction_enabled() -> bool {
    true
}

fn default_idle_context_tokens() -> u64 {
    100_000
}

fn default_keep_recent_tokens() -> u64 {
    20_000
}

fn default_window_ratio() -> f64 {
    crate::compaction::DEFAULT_WINDOW_RATIO
}

/// 与 Anthropic API 服务端压缩的默认触发点相同。
fn default_max_context_tokens() -> u64 {
    150_000
}

fn default_memo_token_estimate() -> u64 {
    1_000
}

fn default_worker_max_context_tokens() -> u64 {
    150_000
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: default_compaction_enabled(),
            idle_secs: default_idle_secs(),
            idle_context_tokens: default_idle_context_tokens(),
            keep_recent_tokens: default_keep_recent_tokens(),
            window_ratio: default_window_ratio(),
            max_context_tokens: default_max_context_tokens(),
            memo_token_estimate: default_memo_token_estimate(),
            worker_max_context_tokens: default_worker_max_context_tokens(),
        }
    }
}

/// `[owner]`：关于用户的设置（产品改版二期，`docs/redesign-bots.md` §9 第 1 条）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerConfig {
    /// 用户时区（IANA 名，如 `Asia/Shanghai`）。主动看看的时刻、整理的「今天」与 journal 日期、
    /// 新建定时不给时区时的默认值都按它算；不写 = 取系统时区（容器里通常是 UTC）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// 数据目录下的各个位置（§12）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathsConfig {
    pub sessions_dir: PathBuf,
    /// Skills 的有序搜索路径，**同名先到先得**（§5.6）。
    #[serde(default)]
    pub skill_dirs: Vec<PathBuf>,
    pub runtime_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub workspaces_dir: PathBuf,
}

/// 一个来源文件及其 mtime——拿它和"当前生效配置的加载时间"比对，
/// 不一致就是"文件改了但没装上"（§3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct SourceFile {
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub path: PathBuf,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub mtime: Timestamp,
}

/// 一份完整的配置快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub start_only: StartOnly,
    /// `model.<alias>` 解析后的完整模型目录。运行时按 alias 选择，不在调用处拼接端点。
    #[serde(default)]
    pub model_catalog: ModelCatalog,
    pub model: ModelConfig,
    pub memory: MemoryConfig,
    /// 助手定义（`bots/<slug>/bot.toml`）与 `default_bot` 指向的 UUID。
    pub agent: AgentConfig,
    #[serde(default)]
    pub execution: ExecutionConfig,
    #[serde(default)]
    pub compaction: CompactionConfig,
    /// `[owner]`：关于用户的设置（时区）。
    #[serde(default)]
    pub owner: OwnerConfig,
    pub paths: PathsConfig,
    /// MCP 服务器（`[mcp.servers.<name>]`，`docs/mcp.md`）。重载时按名字比对：新增的后台连上，
    /// 删掉的撤工具、断开，改了的先删后加（照 pi 的 `mcp_servers_change`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// 外部 agent（`[acp.agents.<name>]`，`docs/acp.md`）。每次调用现读，改了下一次就生效。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acp: BTreeMap<String, AcpAgentConfig>,
    /// 每个凭证**值**的哈希，按变量名索引。值本身不在快照里，这里只够回答"它变了
    /// 没有"。
    #[serde(default)]
    pub credentials: BTreeMap<String, ContentHash>,
    pub loaded_at: Timestamp,
    #[serde(default)]
    pub sources: Vec<SourceFile>,
}

impl ConfigSnapshot {
    /// 这个 bot 能不能用这台服务器：自己连的只有它能用；同一个应用自己连了，就不再用全局那份。
    pub fn app_usable(&self, profile: &crate::types::agent::AgentProfile, server: &str) -> bool {
        match self.mcp.get(server).and_then(|config| config.own.as_ref()) {
            Some(own) => own.bot == profile.id,
            None => {
                !profile.apps_off.iter().any(|app| app == server)
                    && !self.mcp.contains_key(&own_app_name(server, &profile.id))
            }
        }
    }

    /// 两份快照的差异，**只出键名不出值**（§3 第 3 步）。
    pub fn diff(&self, other: &ConfigSnapshot) -> Vec<KeyPath> {
        let left = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        let right = serde_json::to_value(other).unwrap_or(serde_json::Value::Null);
        let mut out = Vec::new();
        diff_value(&KeyPath::new(""), &left, &right, &mut out);
        // `loaded_at` 和 `sources` 每次重载都不同，它们不是配置内容。
        out.retain(|key| {
            !key.as_str().starts_with("loaded_at") && !key.as_str().starts_with("sources")
        });
        out
    }

    /// 差异里有哪些是**只在启动时生效**的键。重载要把它们原样报给操作者。
    pub fn start_only_changes(&self, other: &ConfigSnapshot) -> Vec<KeyPath> {
        self.diff(other)
            .into_iter()
            .filter(|key| key.as_str().starts_with("start_only."))
            .collect()
    }
}

fn diff_value(
    path: &KeyPath,
    left: &serde_json::Value,
    right: &serde_json::Value,
    out: &mut Vec<KeyPath>,
) {
    use serde_json::Value;
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let child = path.child(key);
                match (a.get(key), b.get(key)) {
                    (Some(l), Some(r)) => diff_value(&child, l, r, out),
                    _ => out.push(child),
                }
            }
        }
        // 数组整体比较：出键名就够了，出到下标反而把值的形状泄出来。
        _ if left != right => out.push(path.clone()),
        _ => {}
    }
}

/// 配置校验的一条问题。校验接口与重载共用同一套（§11.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfigIssue {
    pub key: KeyPath,
    pub severity: IssueSeverity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    /// 校验不过——**旧快照原样保留**，哪怕只错一个键（§3 第 1 步）。
    Error,
    /// 例如"某渠道 enabled 但 allow_from 为空"。
    Warning,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::model::Effort;

    use crate::types::AgentProfile;

    fn model(name: &str) -> ModelConfig {
        ModelConfig {
            provider: "openai_compatible".into(),
            base_url: "https://llm.example.com/v1".into(),
            model: name.into(),
            api_key_env: "KOMO_LLM_API_KEY".into(),
            auth: None,
            effort: Some(Effort::new("medium")),
            efforts: None,
            timeout_secs: 120,
            context_window: None,
            price: None,
        }
    }

    fn snapshot() -> ConfigSnapshot {
        ConfigSnapshot {
            execution: ExecutionConfig::default(),
            compaction: CompactionConfig::default(),
            owner: OwnerConfig::default(),
            start_only: StartOnly {
                data_dir: PathBuf::from("/home/u/.komo"),
                listen: "127.0.0.1:7777".into(),
                db_path: PathBuf::from("/home/u/.komo/state.db"),
                otlp_endpoint: None,
                web_dir: None,
                trusted_hosts: vec![],
                oidc: None,
                google: None,
                easytier: false,
                web_serve: true,
                push: PushConfig::default(),
                telegram: None,
                hindsight: None,
            },
            model_catalog: ModelCatalog::default(),
            model: model("chat-a"),
            memory: MemoryConfig {
                extract_idle_secs: 600,
            },
            agent: AgentConfig {
                default_bot: "assistant".into(),
                agents: BTreeMap::from([("assistant".into(), AgentProfile::new("assistant"))]),
            },
            paths: PathsConfig {
                sessions_dir: PathBuf::from("/home/u/.komo/sessions"),
                skill_dirs: vec![PathBuf::from("/home/u/.komo/skills")],
                runtime_dir: PathBuf::from("/home/u/.komo/runtime"),
                logs_dir: PathBuf::from("/home/u/.komo/logs"),
                workspaces_dir: PathBuf::from("/home/u/.komo/workspaces"),
            },
            mcp: BTreeMap::new(),
            acp: BTreeMap::new(),
            credentials: BTreeMap::from([(
                "KOMO_LLM_API_KEY".into(),
                ContentHash::of_str("secret-1"),
            )]),
            loaded_at: "2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            sources: vec![],
        }
    }

    #[test]
    fn an_identical_snapshot_has_no_diff() {
        let mut later = snapshot();
        later.loaded_at = "2026-09-15T09:00:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(snapshot().diff(&later), vec![]);
    }

    #[test]
    fn a_diff_names_keys_and_never_values() {
        let before = snapshot();
        let mut after = snapshot();
        after.model.model = "chat-b".into();
        after.memory.extract_idle_secs = 60;

        let keys = before.diff(&after);
        assert_eq!(
            keys,
            vec![
                KeyPath::new("memory.extract_idle_secs"),
                KeyPath::new("model.model"),
            ]
        );
        for key in &keys {
            assert!(!key.as_str().contains("chat-b"), "{key}");
        }
    }

    #[test]
    fn a_changed_credential_shows_up_as_a_key_not_a_secret() {
        let before = snapshot();
        let mut after = snapshot();
        after
            .credentials
            .insert("KOMO_LLM_API_KEY".into(), ContentHash::of_str("secret-2"));
        assert_eq!(
            before.diff(&after),
            vec![KeyPath::new("credentials.KOMO_LLM_API_KEY")]
        );
    }

    #[test]
    fn start_only_keys_are_reported_separately() {
        let before = snapshot();
        let mut after = snapshot();
        after.start_only.listen = "0.0.0.0:7777".into();
        after.model.model = "chat-b".into();

        assert_eq!(
            before.start_only_changes(&after),
            vec![KeyPath::new("start_only.listen")]
        );
        assert_eq!(before.diff(&after).len(), 2, "其余部分照常报告");
    }

    /// 网页壳目录与受信任的 Host 只在启动时生效（`docs/clients.md` D5、D6）：重载报告要说出来。
    #[test]
    fn web_dir_and_trusted_hosts_are_start_only() {
        let before = snapshot();
        let mut after = snapshot();
        after.start_only.web_dir = Some(PathBuf::from("/srv/komo/web"));
        after.start_only.trusted_hosts = vec!["komo.example.com".into()];
        assert_eq!(
            before.start_only_changes(&after),
            vec![
                KeyPath::new("start_only.trusted_hosts"),
                KeyPath::new("start_only.web_dir")
            ]
        );
    }

    /// MCP 服务器热重载就生效（`docs/mcp.md` §2.2）：差异键是 `mcp`（从无到有、从有到无）或
    /// `mcp.<name>`，不算"要重启"。
    #[test]
    fn mcp_changes_are_not_start_only() {
        let server = |command: &str| McpServerConfig {
            transport: McpTransport::Stdio {
                command: command.into(),
                args: vec![],
                env: vec![],
            },
            tools: None,
            read_only: vec![],
            description: None,
            exposure: McpExposure::default(),
            tool_exposure: BTreeMap::new(),
            outward: vec![],
            enabled: true,
            disabled_tools: vec![],
            own: None,
        };
        let empty = snapshot();
        let mut one = snapshot();
        one.mcp.insert("gh".into(), server("x"));
        assert_eq!(empty.diff(&one), vec![KeyPath::new("mcp")]);
        assert_eq!(empty.start_only_changes(&one), vec![]);

        let mut two = one.clone();
        two.mcp.insert("jira".into(), server("y"));
        assert_eq!(one.diff(&two), vec![KeyPath::new("mcp.jira")]);
        assert_eq!(one.start_only_changes(&two), vec![]);
    }

    /// `tool_exposure`：原名最优先；模式里字面部分最长的赢；都不中就是服务器的 `exposure`。
    #[test]
    fn outward_matches_exact_names_and_patterns() {
        let server = McpServerConfig {
            transport: McpTransport::Stdio {
                command: "x".into(),
                args: vec![],
                env: vec![],
            },
            tools: None,
            read_only: vec![],
            description: None,
            exposure: McpExposure::Codemode,
            tool_exposure: BTreeMap::new(),
            outward: vec!["issue_transit".into(), "apollo_*".into()],
            enabled: true,
            disabled_tools: vec![],
            own: None,
        };
        assert!(server.outward_of("issue_transit"));
        assert!(server.outward_of("apollo_apply_change"));
        assert!(!server.outward_of("issue_get_info"));
    }

    #[test]
    fn tool_exposure_prefers_exact_names_then_the_most_specific_pattern() {
        let mut server = McpServerConfig {
            transport: McpTransport::Stdio {
                command: "x".into(),
                args: vec![],
                env: vec![],
            },
            tools: None,
            read_only: vec![],
            description: None,
            exposure: McpExposure::Direct,
            tool_exposure: BTreeMap::new(),
            outward: vec![],
            enabled: true,
            disabled_tools: vec![],
            own: None,
        };
        server
            .tool_exposure
            .insert("get_*".into(), McpExposure::Codemode);
        server
            .tool_exposure
            .insert("get_secret*".into(), McpExposure::Hidden);
        server
            .tool_exposure
            .insert("get_secret_ok".into(), McpExposure::Direct);
        assert_eq!(server.exposure_of("get_issue"), McpExposure::Codemode);
        assert_eq!(server.exposure_of("get_secret_key"), McpExposure::Hidden);
        assert_eq!(server.exposure_of("get_secret_ok"), McpExposure::Direct);
        assert_eq!(server.exposure_of("list"), McpExposure::Direct);
    }

    #[test]
    fn glob_star_matches_any_run_of_characters() {
        assert!(glob_matches("*", ""));
        assert!(glob_matches("a*c", "abbc"));
        assert!(glob_matches("*_get_*", "issue_get_info"));
        assert!(!glob_matches("a*c", "abcd"));
        assert!(!glob_matches("ab*ba", "aba"));
        assert!(glob_matches("exact", "exact"));
    }

    #[test]
    fn the_login_callback_follows_the_entry_the_request_came_in_on() {
        let oidc = OidcConfig {
            name: String::new(),
            issuer: "https://id.example.com".into(),
            client_id: "komo".into(),
            client_secret_env: DEFAULT_OIDC_SECRET_ENV.into(),
            allowed_subjects: vec!["u-1".into()],
            allowed_emails: vec![],
            public_url: "https://komo.example.com".into(),
            extra_public_urls: vec!["https://komo.tail1.ts.net:8443".into()],
        };
        assert_eq!(
            oidc.public_urls().collect::<Vec<_>>(),
            ["https://komo.example.com", "https://komo.tail1.ts.net:8443"]
        );
        for host in [
            "komo.tail1.ts.net:8443",
            "KOMO.tail1.ts.net",
            "komo.tail1.ts.net.",
        ] {
            assert_eq!(
                oidc.public_url_for_host(Some(host)),
                "https://komo.tail1.ts.net:8443",
                "{host}"
            );
        }
        // 对不上（隧道改写成内网地址）、没带 Host：都回主地址。
        for host in [Some("192.168.50.106:7777"), Some(""), None] {
            assert_eq!(oidc.public_url_for_host(host), "https://komo.example.com");
        }
        assert_eq!(
            OidcConfig::callback_url("https://komo.tail1.ts.net:8443/"),
            "https://komo.tail1.ts.net:8443/auth/callback"
        );
    }
}

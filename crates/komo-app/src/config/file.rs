//! `config.toml` 的文件形状 → 一份 kernel [`ConfigSnapshot`]（§3、§13.3）。
//!
//! 文件结构在这里单独写一遍，不直接 `Deserialize` 快照本身：`model_providers` 只是
//! 连接默认值，`model.<alias>` 才是模型目录项，角色最后解析成完整配置。运行时不再做
//! 继承，也不会把一个模型名拼到另一个模型的端点上。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use komo_kernel::protocol::config::{
    AcpAgentConfig, CompactionConfig, ConfigSnapshot, DEFAULT_GOOGLE_SECRET_ENV,
    DEFAULT_HINDSIGHT_MIN_RERANKER, DEFAULT_OIDC_SECRET_ENV, DEFAULT_TELEGRAM_TOKEN_ENV,
    ExecutionConfig, GOOGLE_ISSUER, HINDSIGHT_MIN_RERANKER_ENV, HindsightConfig, KeyPath,
    McpExposure, McpOauthClient, McpServerConfig, McpTransport, MemoryConfig, OidcConfig, OwnApp,
    PathsConfig, PushConfig, SourceFile, StartOnly, TelegramConfig, own_app_name,
};
use komo_kernel::types::agent::{AgentConfig, LookAroundConfig, LookAroundFrequency};
use komo_kernel::types::memory::{MemoryScope, MemoryScopeParseError};
use komo_kernel::types::model::{CatalogModel, Effort, ModelCatalog, ModelConfig, ModelPrice};
use serde::Deserialize;

use super::error::ConfigError;
use komo_llm::Secrets;

/// 默认监听地址：回环（§3「默认监听回环地址」）。端口取 kernel 示例里的那个。
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7777";
/// 默认模型超时，和 kernel 的 `ModelConfig` 默认一致。
const DEFAULT_TIMEOUT_SECS: u64 = 120;

// ---------------------------------------------------------------- 文件形状

#[derive(Debug, Default, Deserialize)]
pub(super) struct FileConfig {
    #[serde(default)]
    pub gateway: GatewaySection,
    #[serde(default)]
    pub web: WebSection,
    #[serde(default)]
    pub easytier: EasytierSection,
    #[serde(default)]
    pub push: PushSection,
    pub telegram: Option<TelegramSection>,
    #[serde(default)]
    pub auth: AuthSection,
    #[serde(default)]
    pub paths: PathsSection,
    #[serde(default)]
    pub model_providers: BTreeMap<String, ModelProviderSection>,
    #[serde(default)]
    pub model: BTreeMap<String, ModelSection>,
    #[serde(default)]
    pub memory: MemorySection,
    #[serde(default)]
    pub execution: ExecutionSection,
    #[serde(default)]
    pub compaction: CompactionSection,
    #[serde(default)]
    pub owner: OwnerSection,
    /// 没有明确归属的入口走哪个 bot（指向 `bots/<slug>/bot.toml` 里的 `id`）。
    pub default_bot: Option<String>,
    /// 已退役的 `[channels.*]`（聊天渠道在 2026-11-13 删除，`docs/redesign.md` P17）。只为让旧配置里
    /// 留着的键（`enabled`、`allow_from`、`home_chat`、`plugin` ……）逐个落进 `serde_ignored`，
    /// 变成各一条"不认识这个键，已忽略"的警告；里面的值一个都不读。
    #[serde(default)]
    #[allow(dead_code)] // 故意不读：存在只是为了让退役的键被 serde_ignored 点名
    pub channels: std::collections::BTreeMap<String, RetiredChannelSection>,
    #[serde(default)]
    pub mcp: McpSection,
    #[serde(default)]
    pub acp: AcpSection,
    #[serde(default)]
    pub telemetry: TelemetrySection,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct TelemetrySection {
    pub otlp_endpoint: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GatewaySection {
    pub listen: Option<String>,
    /// 除回环与监听地址外还接受的 `Host`（`docs/clients.md` D6）。
    #[serde(default)]
    pub trusted_hosts: Vec<String>,
}

/// `[auth]`：登录（`docs/redesign.md` §2.9）。
#[derive(Debug, Default, Deserialize)]
pub(super) struct AuthSection {
    pub oidc: Option<OidcSection>,
    pub google: Option<GoogleSection>,
}

/// `[auth.google]`：公开地址用 `[auth.oidc]` 的，回调地址也是同一个。
#[derive(Debug, Default, Deserialize)]
pub(super) struct GoogleSection {
    #[serde(default)]
    pub client_id: String,
    /// `.env` 里放客户端密钥的变量名；省略 = `KOMO_GOOGLE_CLIENT_SECRET`。
    pub client_secret_env: Option<String>,
    /// 省略 = 用 `[auth.oidc] allowed_emails`。`sub` 名单不沿用：两家的 `sub` 不是一回事。
    pub allowed_emails: Option<Vec<String>>,
    /// 只给测试换成假的 Google。
    pub issuer: Option<String>,
}

impl GoogleSection {
    fn into_config(self, oidc: &OidcConfig) -> OidcConfig {
        OidcSection {
            name: Some("Google".into()),
            issuer: self.issuer.unwrap_or_else(|| GOOGLE_ISSUER.into()),
            client_id: self.client_id,
            client_secret_env: self
                .client_secret_env
                .or_else(|| Some(DEFAULT_GOOGLE_SECRET_ENV.into())),
            allowed_subjects: Vec::new(),
            allowed_emails: self
                .allowed_emails
                .unwrap_or_else(|| oidc.allowed_emails.clone()),
            public_url: oidc.public_url.clone(),
            extra_public_urls: oidc.extra_public_urls.clone(),
        }
        .into_config()
    }
}

/// `[auth.oidc]`。
#[derive(Debug, Default, Deserialize)]
pub(super) struct OidcSection {
    /// 登录按钮上写的名字；省略 = `issuer` 的主机名。
    pub name: Option<String>,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub client_id: String,
    /// `.env` 里放客户端密钥的变量名；省略 = `KOMO_OIDC_CLIENT_SECRET`。
    pub client_secret_env: Option<String>,
    #[serde(default)]
    pub allowed_subjects: Vec<String>,
    #[serde(default)]
    pub allowed_emails: Vec<String>,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub extra_public_urls: Vec<String>,
}

impl OidcSection {
    fn into_config(self) -> OidcConfig {
        let trimmed = |items: Vec<String>| -> Vec<String> {
            items
                .into_iter()
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect()
        };
        let issuer = self.issuer.trim().trim_end_matches('/').to_string();
        OidcConfig {
            name: self
                .name
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    let host = issuer.split_once("://").map_or(&*issuer, |(_, rest)| rest);
                    host.split('/').next().unwrap_or_default().to_string()
                }),
            issuer,
            client_id: self.client_id.trim().to_string(),
            client_secret_env: self
                .client_secret_env
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| DEFAULT_OIDC_SECRET_ENV.to_string()),
            allowed_subjects: trimmed(self.allowed_subjects),
            allowed_emails: trimmed(self.allowed_emails),
            public_url: self.public_url.trim().trim_end_matches('/').to_string(),
            extra_public_urls: trimmed(self.extra_public_urls)
                .into_iter()
                .map(|url| url.trim_end_matches('/').to_string())
                .collect(),
        }
    }
}

/// `[easytier]`：手机直连。
#[derive(Debug, Default, Deserialize)]
pub(super) struct EasytierSection {
    #[serde(default)]
    pub enabled: bool,
}

/// `[web]`：网页壳（`docs/clients.md` D5）。
#[derive(Debug, Default, Deserialize)]
pub(super) struct WebSection {
    /// 静态文件目录；相对路径按 `config.toml` 所在目录算。
    pub dir: Option<PathBuf>,
    /// Gateway 是否托管网页；省略 = 托管。
    pub serve: Option<bool>,
}

/// `[push]`：浏览器推送。
#[derive(Debug, Default, Deserialize)]
pub(super) struct PushSection {
    /// 总开关；省略 = 开。
    pub enabled: Option<bool>,
    /// VAPID `sub`（`mailto:` 或 `https:`）；省略 = 用 `[auth.oidc] public_url`。
    pub subject: Option<String>,
}

/// `[telegram]`：备用入口（`docs/telegram.md`）。有这一节就开。
#[derive(Debug, Deserialize)]
pub(super) struct TelegramSection {
    /// 操作者的 Telegram 用户 id。必填：没有它谁的消息都不该收。
    pub operator: i64,
    /// `.env` 里放 bot token 的变量名；省略 = `KOMO_TELEGRAM_BOT_TOKEN`。
    pub token_env: Option<String>,
    /// Bot API 端点；省略 = 官方。
    pub endpoint: Option<String>,
}

impl TelegramSection {
    fn into_config(self) -> TelegramConfig {
        TelegramConfig {
            operator: self.operator,
            token_env: self
                .token_env
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| DEFAULT_TELEGRAM_TOKEN_ENV.to_string()),
            endpoint: self
                .endpoint
                .map(|endpoint| endpoint.trim().trim_end_matches('/').to_string())
                .filter(|endpoint| !endpoint.is_empty()),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PathsSection {
    pub data_dir: Option<PathBuf>,
    pub db_path: Option<PathBuf>,
    pub sessions_dir: Option<PathBuf>,
    pub runtime_dir: Option<PathBuf>,
    pub logs_dir: Option<PathBuf>,
    pub workspaces_dir: Option<PathBuf>,
    #[serde(default)]
    pub skill_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct ModelProviderSection {
    pub base_url: Option<String>,
    #[serde(alias = "env_key")]
    pub api_key_env: Option<String>,
    pub api_backend: Option<String>,
    pub timeout_secs: Option<u64>,
    /// 凭证来源不是 `.env` 变量（目前只有 `"chatgpt"`，§13.3）；与 `api_key_env` 互斥，
    /// 校验阶段判。
    pub auth: Option<String>,
    /// 设置页显示的名字（"Acme 网关"）；运行时不读，模型靠 id 找它。
    #[allow(dead_code)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ModelSection {
    /// 只有 `completion`。旧配置里 `type = "embedding"` 的项（内置记忆的向量模型）跳过并警告，
    /// 不让整份配置起不来。
    #[serde(rename = "type", default)]
    pub model_type: Option<String>,
    pub model: String,
    pub name: Option<String>,
    pub model_provider: Option<String>,
    pub base_url: Option<String>,
    #[serde(alias = "env_key")]
    pub api_key_env: Option<String>,
    pub api_backend: Option<String>,
    /// 凭证来源不是 `.env` 变量（目前只有 `"chatgpt"`，§13.3）；与 `api_key_env` 互斥，
    /// 校验阶段判。
    pub auth: Option<String>,
    pub effort: Option<String>,
    /// 操作者显式声明这个模型支持哪些档位（§13.3 的"显式能力声明"）。省略 = 问适配器
    /// 自己的内建表；写成空表 = 这个模型一档都不支持。
    pub efforts: Option<Vec<String>>,
    pub timeout_secs: Option<u64>,
    pub context_window: Option<u64>,
    /// 额度用完或连着失败时换用的另一个 `[model.<alias>]`。
    pub fallback: Option<String>,
    pub price: Option<ModelPriceSection>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ModelPriceSection {
    pub input: f64,
    pub cached_input: Option<f64>,
    pub cache_write: Option<f64>,
    pub output: f64,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct MemorySection {
    /// 会话空闲多久后把窗口交给 Hindsight：`"10m"`、`"90s"`、`"2h"`。
    pub extract_idle: Option<String>,
    /// 记忆服务（`docs/lean.md` §5）。改了要重启。没写就是没配，记忆功能关闭。
    pub hindsight: Option<HindsightSection>,
}

/// `[memory.hindsight]`。
#[derive(Debug, Deserialize)]
pub(super) struct HindsightSection {
    pub url: String,
    /// 省略 = `komo`。
    pub bank: Option<String>,
}

impl HindsightSection {
    /// 重排下限从 `.env` 读；写了但不是数记成 NaN，交给校验报错（不悄悄换成默认）。
    fn into_config(self, secrets: &Secrets) -> HindsightConfig {
        let min_reranker = secrets
            .get(HINDSIGHT_MIN_RERANKER_ENV)
            .map(|raw| raw.trim().parse::<f64>().unwrap_or(f64::NAN))
            .unwrap_or(DEFAULT_HINDSIGHT_MIN_RERANKER);
        HindsightConfig {
            url: self.url.trim().trim_end_matches('/').to_string(),
            bank: self
                .bank
                .map(|bank| bank.trim().to_string())
                .filter(|bank| !bank.is_empty())
                .unwrap_or_else(|| "komo".to_string()),
            min_reranker,
        }
    }
}

/// `"10m"` / `"90s"` / `"2h"` → 秒。
fn parse_idle_secs(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (digits, unit) = raw.split_at(raw.len().checked_sub(1)?);
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    digits.trim().parse::<u64>().ok()?.checked_mul(unit)
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ExecutionSection {
    pub model_result_bytes: Option<usize>,
    pub call_timeout_secs: Option<u64>,
    pub detach_after_secs: Option<u64>,
    pub decay_threshold_bytes: Option<usize>,
    pub decay_full_sends: Option<u32>,
    pub decay_head_bytes: Option<usize>,
    pub decay_tail_bytes: Option<usize>,
    pub script_timeout_max_secs: Option<u64>,
    pub worker_script_timeout_max_secs: Option<u64>,
    pub hidden_run_retention_days: Option<u32>,
    pub worker_retention_days: Option<u32>,
    pub cron_max_rounds: Option<u32>,
    pub task_sandbox: Option<bool>,
    pub task_hosts: Option<Vec<String>>,
    pub task_memory_mib: Option<u64>,
    pub task_cpus: Option<u32>,
}

impl ExecutionSection {
    fn into_execution(self) -> ExecutionConfig {
        let base = ExecutionConfig::default();
        ExecutionConfig {
            model_result_bytes: self.model_result_bytes.unwrap_or(base.model_result_bytes),
            call_timeout_secs: self.call_timeout_secs.unwrap_or(base.call_timeout_secs),
            detach_after_secs: self.detach_after_secs.unwrap_or(base.detach_after_secs),
            decay_threshold_bytes: self
                .decay_threshold_bytes
                .unwrap_or(base.decay_threshold_bytes),
            decay_full_sends: self.decay_full_sends.unwrap_or(base.decay_full_sends),
            decay_head_bytes: self.decay_head_bytes.unwrap_or(base.decay_head_bytes),
            decay_tail_bytes: self.decay_tail_bytes.unwrap_or(base.decay_tail_bytes),
            script_timeout_max_secs: self
                .script_timeout_max_secs
                .unwrap_or(base.script_timeout_max_secs),
            worker_script_timeout_max_secs: self
                .worker_script_timeout_max_secs
                .unwrap_or(base.worker_script_timeout_max_secs),
            hidden_run_retention_days: self
                .hidden_run_retention_days
                .unwrap_or(base.hidden_run_retention_days),
            worker_retention_days: self
                .worker_retention_days
                .unwrap_or(base.worker_retention_days),
            cron_max_rounds: self.cron_max_rounds.unwrap_or(base.cron_max_rounds),
            task_sandbox: self.task_sandbox.unwrap_or(base.task_sandbox),
            task_hosts: self.task_hosts.unwrap_or(base.task_hosts),
            task_memory_mib: self.task_memory_mib.unwrap_or(base.task_memory_mib),
            task_cpus: self.task_cpus.unwrap_or(base.task_cpus),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct CompactionSection {
    pub enabled: Option<bool>,
    pub idle_secs: Option<u64>,
    pub idle_context_tokens: Option<u64>,
    pub keep_recent_tokens: Option<u64>,
    pub window_ratio: Option<f64>,
    pub max_context_tokens: Option<u64>,
    pub memo_token_estimate: Option<u64>,
    pub worker_max_context_tokens: Option<u64>,
}

impl CompactionSection {
    fn into_compaction(self) -> CompactionConfig {
        let base = CompactionConfig::default();
        CompactionConfig {
            enabled: self.enabled.unwrap_or(base.enabled),
            idle_secs: self.idle_secs.unwrap_or(base.idle_secs),
            idle_context_tokens: self.idle_context_tokens.unwrap_or(base.idle_context_tokens),
            keep_recent_tokens: self.keep_recent_tokens.unwrap_or(base.keep_recent_tokens),
            window_ratio: self.window_ratio.unwrap_or(base.window_ratio),
            max_context_tokens: self.max_context_tokens.unwrap_or(base.max_context_tokens),
            memo_token_estimate: self.memo_token_estimate.unwrap_or(base.memo_token_estimate),
            worker_max_context_tokens: self
                .worker_max_context_tokens
                .unwrap_or(base.worker_max_context_tokens),
        }
    }
}

/// `[owner]`：用户时区。空串当没写。
#[derive(Debug, Default, Deserialize)]
pub(super) struct OwnerSection {
    pub timezone: Option<String>,
}

impl OwnerSection {
    fn into_owner(self) -> komo_kernel::protocol::config::OwnerConfig {
        komo_kernel::protocol::config::OwnerConfig {
            timezone: self
                .timezone
                .map(|zone| zone.trim().to_owned())
                .filter(|zone| !zone.is_empty()),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct LookAroundSection {
    pub enabled: Option<bool>,
    pub every: Option<LookAroundFrequency>,
    pub weekdays_only: Option<bool>,
    pub focus: Option<String>,
}

impl LookAroundSection {
    pub(super) fn into_config(self) -> LookAroundConfig {
        let base = LookAroundConfig::default();
        LookAroundConfig {
            enabled: self.enabled.unwrap_or(base.enabled),
            every: self.every.unwrap_or(base.every),
            weekdays_only: self.weekdays_only.unwrap_or(base.weekdays_only),
            focus: self
                .focus
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty()),
        }
    }
}

/// `[acp.agents.<name>]`（`docs/acp.md`）。
#[derive(Debug, Default, Deserialize)]
pub(super) struct AcpSection {
    #[serde(default)]
    pub agents: BTreeMap<String, AcpAgentConfig>,
}

/// `[mcp.servers.<name>]`（`docs/mcp.md`）。`command` 与 `url` 恰好写一个。
#[derive(Debug, Default, Deserialize)]
pub(super) struct McpSection {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerSection>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct McpServerSection {
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<String>,
    pub url: Option<String>,
    pub bearer_token_env: Option<String>,
    #[serde(default)]
    pub oauth: bool,
    /// komo 自带的服务器，代替 `command` / `url`。
    pub builtin: Option<BuiltinServer>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret_env: Option<String>,
    #[serde(default)]
    pub oauth_scopes: Vec<String>,
    /// 只给 `builtin = "outlook"`；不写是个人账号。
    pub oauth_tenant: Option<String>,
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub read_only: Vec<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub exposure: McpExposure,
    #[serde(default)]
    pub tool_exposure: BTreeMap<String, McpExposure>,
    #[serde(default)]
    pub outward: Vec<String>,
    /// 整台关闭写 `enabled = false`；不写 = 开。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BuiltinServer {
    Outlook,
}

fn default_enabled() -> bool {
    true
}

impl McpServerSection {
    fn into_config(self, name: &str, base: &Path) -> Result<McpServerConfig, ConfigError> {
        let invalid = |message: &str| ConfigError::Io {
            path: base.join("config.toml"),
            message: format!("[mcp.servers.{name}] {message}"),
        };
        if self.builtin.is_none() && self.oauth_tenant.is_some() {
            return Err(invalid("oauth_tenant 只用于 builtin = \"outlook\""));
        }
        if self.builtin.is_none()
            && !self.oauth
            && (self.oauth_client_id.is_some()
                || self.oauth_client_secret_env.is_some()
                || !self.oauth_scopes.is_empty())
        {
            return Err(invalid(
                "oauth_client_id / oauth_client_secret_env / oauth_scopes 要与 oauth = true 一起写",
            ));
        }
        if self.oauth_client_secret_env.is_some() && self.oauth_client_id.is_none() {
            return Err(invalid(
                "写了 oauth_client_secret_env 就要写 oauth_client_id",
            ));
        }
        let transport = match (self.command, self.url) {
            (None, None) if let Some(BuiltinServer::Outlook) = self.builtin => {
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || self.bearer_token_env.is_some()
                    || !self.oauth_scopes.is_empty()
                {
                    return Err(invalid(
                        "builtin 不能与 args / env / bearer_token_env / oauth_scopes 一起写",
                    ));
                }
                let id = self
                    .oauth_client_id
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| invalid("builtin = \"outlook\" 要写 oauth_client_id"))?;
                McpTransport::Outlook {
                    client: McpOauthClient {
                        id,
                        secret_env: self.oauth_client_secret_env,
                    },
                    tenant: self
                        .oauth_tenant
                        .unwrap_or_else(|| komo_tools::outlook::PERSONAL_TENANT.to_string()),
                }
            }
            _ if self.builtin.is_some() => {
                return Err(invalid("builtin 不能与 command / url 一起写"));
            }
            (Some(command), None) => {
                if self.bearer_token_env.is_some() || self.oauth {
                    return Err(invalid("bearer_token_env / oauth 只用于 url"));
                }
                McpTransport::Stdio {
                    command,
                    args: self.args,
                    env: self.env,
                }
            }
            (None, Some(url)) => {
                if !self.args.is_empty() || !self.env.is_empty() {
                    return Err(invalid("args / env 只用于 command"));
                }
                if self.oauth && self.bearer_token_env.is_some() {
                    return Err(invalid("oauth 与 bearer_token_env 只能写一个"));
                }
                McpTransport::Http {
                    url,
                    bearer_token_env: self.bearer_token_env,
                    oauth: self.oauth,
                    oauth_client: self.oauth_client_id.map(|id| McpOauthClient {
                        id,
                        secret_env: self.oauth_client_secret_env,
                    }),
                    oauth_scopes: self.oauth_scopes,
                }
            }
            _ => return Err(invalid("command、url、builtin 要恰好写一个")),
        };
        Ok(McpServerConfig {
            transport,
            tools: self.tools,
            read_only: self.read_only,
            description: self
                .description
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty()),
            exposure: self.exposure,
            tool_exposure: self.tool_exposure,
            outward: self.outward,
            enabled: self.enabled,
            disabled_tools: self.disabled_tools,
            own: None,
        })
    }
}

pub(super) fn parse_memory_scope(raw: &str, source: &Path) -> Result<MemoryScope, ConfigError> {
    raw.trim()
        .parse()
        .map_err(|error: MemoryScopeParseError| ConfigError::Io {
            path: source.to_path_buf(),
            message: format!("memory_scope {error}"),
        })
}

/// 一个退役渠道的表：故意没有字段（见 [`FileConfig::channels`]）。
#[derive(Debug, Default, Deserialize)]
pub(super) struct RetiredChannelSection {}

// ---------------------------------------------------------------- 装配

/// Komo 自己用的密钥加密后的文件名（在数据目录里）。
pub const SEALED_ENV_FILE: &str = "env.sealed";

/// 来源文件的位置（`config.toml`、`.env` 与它的密文、 `{data}/bots/*/bot.toml`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub config: PathBuf,
    pub env: PathBuf,
    /// 加密存着的密钥（[`super::env::EnvStore`]）。
    pub sealed: PathBuf,
    pub bots_dir: PathBuf,
}

impl Sources {
    pub fn under(home: &Path) -> Self {
        Sources {
            config: home.join("config.toml"),
            env: home.join(".env"),
            sealed: home.join(SEALED_ENV_FILE),
            bots_dir: home.join("bots"),
        }
    }

    pub fn all(&self) -> Vec<PathBuf> {
        let mut paths = vec![self.config.clone(), self.env.clone(), self.sealed.clone()];
        paths.extend(self.bot_files());
        paths
    }

    pub fn bot_files(&self) -> Vec<PathBuf> {
        bot_toml_files(&self.bots_dir)
    }

    /// 存在的那些文件的 mtime——`changed_since` 比的就是它（§3）。
    pub fn stamps(&self) -> Vec<SourceFile> {
        self.all()
            .into_iter()
            .filter_map(|path| {
                let mtime = std::fs::metadata(&path).ok()?.modified().ok()?;
                Some(SourceFile {
                    path,
                    // jiff 只表示 -9999..=9999 年；越界的 mtime 只可能是坏时钟，按纪元算，文件照样列出。
                    mtime: Timestamp::try_from(mtime).unwrap_or(Timestamp::UNIX_EPOCH),
                })
            })
            .collect()
    }
}

fn bot_toml_files(bots_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(bots_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let dir = entry.path();
            if !dir.is_dir() {
                return None;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                return None;
            }
            let file = dir.join("bot.toml");
            file.is_file().then_some(file)
        })
        .collect();
    paths.sort();
    paths
}

/// 相对路径按**配置文件所在目录**解析（§12）。
pub(super) fn resolve(base: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

/// 一份完整快照。**解析不做校验**：问题由 [`super::validate`] 给出，才能"一次报全"
/// 而不是遇到第一个就停（§3）。
pub(super) fn assemble(
    file: FileConfig,
    home: &Path,
    sources: &Sources,
    secrets: &Secrets,
    now: Timestamp,
    bots: Option<&Path>,
) -> Result<(ConfigSnapshot, Vec<String>), ConfigError> {
    let base = sources
        .config
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.to_path_buf());

    let data_dir = file
        .paths
        .data_dir
        .clone()
        .map(|dir| resolve(&base, dir))
        .unwrap_or_else(|| home.to_path_buf());

    let listen = super::env::env_override(super::env::KOMO_LISTEN)
        .or(file.gateway.listen)
        .unwrap_or_else(|| DEFAULT_LISTEN.to_string());

    let oidc = file.auth.oidc.map(OidcSection::into_config);
    let google = file.auth.google;
    if google.is_some() && oidc.is_none() {
        return Err(ConfigError::Missing {
            key: KeyPath::new("auth.oidc"),
            file: sources.config.clone(),
            message: format!(
                "[auth.google] 的公开地址写在 [auth.oidc] 里。只用 Google 登录时不用 [auth.google]，把 [auth.oidc] 的 issuer 写成 {GOOGLE_ISSUER}"
            ),
        });
    }
    let start_only = StartOnly {
        db_path: resolve(
            &base,
            file.paths
                .db_path
                .clone()
                .unwrap_or_else(|| data_dir.join("state.db")),
        ),
        data_dir: data_dir.clone(),
        listen,
        web_dir: file.web.dir.map(|dir| resolve(&base, dir)),
        trusted_hosts: file
            .gateway
            .trusted_hosts
            .iter()
            .map(|host| host.trim().to_string())
            .filter(|host| !host.is_empty())
            .collect(),
        otlp_endpoint: file
            .telemetry
            .otlp_endpoint
            .map(|endpoint| endpoint.trim().to_string())
            .filter(|endpoint| !endpoint.is_empty()),
        google: google
            .zip(oidc.as_ref())
            .map(|(google, oidc)| google.into_config(oidc)),
        oidc,
        easytier: file.easytier.enabled,
        web_serve: file.web.serve.unwrap_or(true),
        push: PushConfig {
            enabled: file.push.enabled.unwrap_or(true),
            subject: file
                .push
                .subject
                .map(|subject| subject.trim().to_string())
                .filter(|subject| !subject.is_empty()),
        },
        telegram: file.telegram.map(TelegramSection::into_config),
        hindsight: file
            .memory
            .hindsight
            .map(|section| section.into_config(secrets)),
    };

    let mut mcp: BTreeMap<String, McpServerConfig> = file
        .mcp
        .servers
        .into_iter()
        .map(|(name, server)| {
            let config = server.into_config(&name, &base)?;
            Ok((name, config))
        })
        .collect::<Result<_, ConfigError>>()?;

    let paths = PathsConfig {
        sessions_dir: resolve(
            &base,
            file.paths
                .sessions_dir
                .unwrap_or_else(|| data_dir.join("sessions")),
        ),
        skill_dirs: file
            .paths
            .skill_dirs
            .into_iter()
            .map(|dir| resolve(&base, dir))
            .collect(),
        runtime_dir: resolve(
            &base,
            file.paths
                .runtime_dir
                .unwrap_or_else(|| data_dir.join("runtime")),
        ),
        logs_dir: resolve(
            &base,
            file.paths.logs_dir.unwrap_or_else(|| data_dir.join("logs")),
        ),
        workspaces_dir: resolve(
            &base,
            file.paths
                .workspaces_dir
                .unwrap_or_else(|| data_dir.join("workspaces")),
        ),
    };

    let mut model_catalog = assemble_catalog(file.model_providers, file.model, &sources.config)?;
    add_agents(&mut model_catalog, &file.acp.agents);
    let (agents, _bot_paths, bot_unknown) =
        super::bots::load_bots(bots.unwrap_or(&data_dir.join("bots")), &data_dir)?;
    if agents.is_empty() {
        return Err(ConfigError::Missing {
            key: KeyPath::new("default_bot"),
            file: sources.config.clone(),
            message: "至少要有一个 bot（在 `bots/<slug>/bot.toml` 里定义，并用 `default_bot = \"<uuid>\"` 指定默认 bot）"
                .into(),
        });
    }
    let default_bot = file.default_bot.unwrap_or_else(|| {
        if agents.len() == 1 {
            agents.keys().next().expect("刚判过非空").clone()
        } else {
            String::new()
        }
    });
    let agent = AgentConfig {
        default_bot,
        agents,
    };
    add_own_apps(&mut mcp, &agent);
    let model = agent
        .get(&agent.default_bot)
        .and_then(|profile| model_catalog.completion(&profile.model))
        // 起标题、压缩、后台任务这些都用它，外部 agent 驱动不了这些。
        .filter(|model| model.driver().is_none())
        .or_else(|| {
            model_catalog
                .entries
                .values()
                .filter_map(CatalogModel::completion)
                .find(|model| model.driver().is_none())
        })
        .cloned()
        .ok_or_else(|| ConfigError::Missing {
            key: KeyPath::new("model"),
            file: sources.config.clone(),
            message: "至少需要一个 [model.<alias>]（completion）".into(),
        })?;

    let extract_idle_secs = match file.memory.extract_idle.as_deref() {
        Some(raw) => parse_idle_secs(raw).ok_or_else(|| ConfigError::Parse {
            file: sources.config.clone(),
            message: format!("memory.extract_idle `{raw}` 要写成 \"10m\" / \"90s\" / \"2h\""),
        })?,
        None => MemoryConfig::default_idle_secs(),
    };
    let memory = MemoryConfig { extract_idle_secs };

    let mut credentials = credential_fingerprints(&model_catalog, secrets, &data_dir);
    // OIDC 客户端密钥在不在，由 `validate` 靠这一行回答（值不进快照）。
    for oidc in start_only.oidc.iter().chain(&start_only.google) {
        credentials.extend(secrets.fingerprints([oidc.client_secret_env.as_str()]));
    }
    let mut all_sources = sources.clone();
    all_sources.bots_dir = data_dir.join("bots");

    Ok((
        ConfigSnapshot {
            start_only,
            model_catalog,
            model,
            memory,
            agent,
            execution: file.execution.into_execution(),
            compaction: file.compaction.into_compaction(),
            owner: file.owner.into_owner(),
            paths,
            mcp,
            acp: file.acp.agents,
            credentials,
            loaded_at: now,
            sources: all_sources.stamps(),
        },
        bot_unknown,
    ))
}

/// 开着的外部 agent 也进模型目录，Bot 像选模型一样选它（`docs/acp.md` §6）：`<agent>` 用它自己的默认模型，
/// `<agent>/<模型>` 指定一个。用户写了同名的 `[model.<alias>]` 就以用户的为准。
fn add_agents(catalog: &mut ModelCatalog, agents: &BTreeMap<String, AcpAgentConfig>) {
    for (agent, config) in agents.iter().filter(|(_, config)| config.enabled) {
        let models = config.models.iter().map(String::as_str);
        for model in std::iter::once("").chain(models) {
            let alias = agent_alias(agent, model);
            catalog
                .entries
                .entry(alias.clone())
                .or_insert(CatalogModel::Completion {
                    name: alias,
                    model_provider: Some(agent.clone()),
                    fallback: None,
                    config: ModelConfig::driven_by(agent, model),
                });
        }
    }
}

pub(super) fn agent_alias(agent: &str, model: &str) -> String {
    match model {
        "" => agent.to_owned(),
        model => format!("{agent}/{model}"),
    }
}

/// 每个 bot 自己连的应用（`bot.toml` 的 `own_apps`）各成一台服务器：设置照抄全局那台，名字不同，登录就各存各的。
/// 全局那台断开了，它照样连着。配置里没有的、不是网页登录的跳过。
fn add_own_apps(mcp: &mut BTreeMap<String, McpServerConfig>, agent: &AgentConfig) {
    for (bot, profile) in &agent.agents {
        for app in &profile.own_apps {
            let name = own_app_name(app, bot);
            let Some(base) = mcp.get(app).filter(|base| base.signs_in()) else {
                continue;
            };
            let own = McpServerConfig {
                enabled: true,
                own: Some(OwnApp {
                    app: app.clone(),
                    bot: bot.clone(),
                }),
                ..base.clone()
            };
            mcp.entry(name).or_insert(own);
        }
    }
}

fn assemble_catalog(
    providers: BTreeMap<String, ModelProviderSection>,
    models: BTreeMap<String, ModelSection>,
    config_file: &Path,
) -> Result<ModelCatalog, ConfigError> {
    if models.is_empty() {
        return Err(ConfigError::Missing {
            key: KeyPath::new("model"),
            file: config_file.to_path_buf(),
            message: "至少需要一个 [model.<alias>]".into(),
        });
    }

    let mut entries = BTreeMap::new();
    for (alias, section) in models {
        // 向量模型随内置记忆下线：旧配置里留着的项直接不进目录（`[memory] embedding` 同理是未知键）。
        if section.model_type.as_deref() == Some("embedding") {
            continue;
        }
        let provider = match section.model_provider.as_deref() {
            Some(name) => Some(providers.get(name).ok_or_else(|| ConfigError::Missing {
                key: KeyPath::new(format!("model.{alias}.model_provider")),
                file: config_file.to_path_buf(),
                message: format!("没有 [model_providers.{name}]"),
            })?),
            None => None,
        };

        let base_url = inherited_string(
            section.base_url.as_deref(),
            provider.and_then(|p| p.base_url.as_deref()),
            &format!("model.{alias}.base_url"),
            config_file,
        )?;
        let api_backend = inherited_string(
            section.api_backend.as_deref(),
            provider.and_then(|p| p.api_backend.as_deref()),
            &format!("model.{alias}.api_backend"),
            config_file,
        )?;
        // `auth` 与 `api_key_env` 互斥（校验阶段判，§13.3）；配了 `auth` 时凭证不从
        // `.env` 变量取，`api_key_env` 允许留空——不在这里报"必填字段缺失"。
        let auth = inherited_optional(
            section.auth.as_deref(),
            provider.and_then(|p| p.auth.as_deref()),
        );
        let api_key_env = if auth.is_some() {
            section
                .api_key_env
                .as_deref()
                .or_else(|| provider.and_then(|p| p.api_key_env.as_deref()))
                .map(str::trim)
                .unwrap_or_default()
                .to_string()
        } else {
            inherited_string(
                section.api_key_env.as_deref(),
                provider.and_then(|p| p.api_key_env.as_deref()),
                &format!("model.{alias}.api_key_env"),
                config_file,
            )?
        };
        let timeout_secs = section
            .timeout_secs
            .or_else(|| provider.and_then(|p| p.timeout_secs))
            .unwrap_or(DEFAULT_TIMEOUT_SECS);
        let common = ModelConfig {
            // 运行时 provider 字段仍表示协议 adapter；供应商 alias 单独留在 catalog。
            provider: api_backend.trim().to_ascii_lowercase(),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: section.model.trim().to_string(),
            api_key_env: api_key_env.trim().to_string(),
            auth,
            effort: section.effort.map(Effort::new),
            efforts: section
                .efforts
                .map(|levels| levels.into_iter().map(Effort::new).collect()),
            timeout_secs,
            context_window: None,
            price: None,
        };
        let name = section.name.unwrap_or_else(|| alias.clone());
        let model_provider = section.model_provider;
        let entry = CatalogModel::Completion {
            name,
            model_provider,
            fallback: section.fallback.map(|alias| alias.trim().to_string()),
            config: ModelConfig {
                context_window: section.context_window,
                price: section.price.map(|p| ModelPrice {
                    input: p.input,
                    cached_input: p.cached_input,
                    cache_write: p.cache_write,
                    output: p.output,
                }),
                ..common
            },
        };
        entries.insert(alias, entry);
    }

    Ok(ModelCatalog { entries })
}

fn inherited_string(
    own: Option<&str>,
    inherited: Option<&str>,
    key: &str,
    config_file: &Path,
) -> Result<String, ConfigError> {
    own.or(inherited)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ConfigError::Missing {
            key: KeyPath::new(key),
            file: config_file.to_path_buf(),
            message: "model 与 model_provider 都没有提供这个必填字段".into(),
        })
}

/// 同 [`inherited_string`]，但这一项是可选的——没写就是 `None`，不报错（`auth` 用它）。
fn inherited_optional(own: Option<&str>, inherited: Option<&str>) -> Option<String> {
    own.or(inherited)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// 快照里的凭证**指纹**：这份配置引用到的变量名，
/// 再加上（用到了 `auth = "chatgpt"` 时）ChatGPT 凭证文件本身的指纹（§13.3）。
fn credential_fingerprints(
    catalog: &ModelCatalog,
    secrets: &Secrets,
    data_dir: &Path,
) -> BTreeMap<String, komo_kernel::types::digest::ContentHash> {
    let mut names: Vec<String> = catalog
        .entries
        .values()
        .filter(|model| model.common().auth.is_none())
        .map(|model| model.common().api_key_env.clone())
        .collect();
    names.sort();
    names.dedup();
    let mut fingerprints = secrets.fingerprints(names.iter().map(String::as_str));

    let uses_chatgpt_auth = catalog
        .entries
        .values()
        .any(|model| model.common().auth.as_deref() == Some(komo_llm::CHATGPT_AUTH));
    if uses_chatgpt_auth {
        let path = komo_llm::codex_auth::credentials_path(data_dir);
        if let Some(hash) = komo_llm::codex_auth::fingerprint(&path) {
            fingerprints.insert(
                komo_llm::codex_auth::CREDENTIAL_FINGERPRINT_KEY.to_string(),
                hash,
            );
        }
    }
    fingerprints
}

//! `config.toml` 的文件形状 → 一份 kernel [`ConfigSnapshot`]（§3、§13.3）。
//!
//! 文件结构在这里单独写一遍，不直接 `Deserialize` 快照本身：`model_providers` 只是
//! 连接默认值，`model.<alias>` 才是模型目录项，角色最后解析成完整配置。运行时不再做
//! 继承，也不会把一个模型名拼到另一个模型的端点上。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use komo_kernel::protocol::config::{
    CompactionConfig, ConfigSnapshot, ConsolidateConfig, DEFAULT_HINDSIGHT_MIN_RERANKER,
    DEFAULT_OIDC_SECRET_ENV, DEFAULT_TELEGRAM_TOKEN_ENV, ExecutionConfig,
    HINDSIGHT_MIN_RERANKER_ENV, HindsightConfig, KeyPath, McpExposure, McpServerConfig,
    McpTransport, MemoryConfig, OidcConfig, PathsConfig, ProviderMode, PushConfig, RetrievalConfig,
    SourceFile, StartOnly, TelegramConfig, TypesafeConfig,
};
use komo_kernel::types::agent::{AgentConfig, AgentProfile, MemoryMode, SandboxMode};
use komo_kernel::types::memory::{MemoryScopeParseError, RetrievalMode};
use komo_kernel::types::model::{
    CatalogModel, Effort, EmbeddingConfig, ModelCatalog, ModelConfig, ModelPrice, ModelType,
};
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
    pub models: Option<ModelsSection>,
    #[serde(default)]
    pub memory: MemorySection,
    #[serde(default)]
    pub execution: ExecutionSection,
    #[serde(default)]
    pub compaction: CompactionSection,
    #[serde(default)]
    pub typesafe: TypesafeSection,
    /// 没有明确归属的入口（TUI / CLI / Cron）走哪个 Agent。**必须指向一个声明过的
    /// `[agents.<id>]`**；一个 Agent 都不声明就是配置不完整（校验会拒绝）。
    pub default_agent: Option<String>,
    #[serde(default)]
    pub agents: std::collections::BTreeMap<String, AgentSection>,
    /// 已退役的 `[channels.*]`（聊天渠道在 2026-11-13 删除，`docs/redesign.md` P17）。只为让旧配置里
    /// 留着的键（`enabled`、`allow_from`、`home_chat`、`plugin` ……）逐个落进 `serde_ignored`，
    /// 变成各一条"不认识这个键，已忽略"的警告；里面的值一个都不读。
    #[serde(default)]
    #[allow(dead_code)] // 故意不读：存在只是为了让退役的键被 serde_ignored 点名
    pub channels: std::collections::BTreeMap<String, RetiredChannelSection>,
    #[serde(default)]
    pub mcp: McpSection,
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
}

/// `[auth.oidc]`。
#[derive(Debug, Default, Deserialize)]
pub(super) struct OidcSection {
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
        OidcConfig {
            issuer: self.issuer.trim().trim_end_matches('/').to_string(),
            client_id: self.client_id.trim().to_string(),
            client_secret_env: self
                .client_secret_env
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| DEFAULT_OIDC_SECRET_ENV.to_string()),
            allowed_subjects: trimmed(self.allowed_subjects),
            allowed_emails: trimmed(self.allowed_emails),
            public_url: self.public_url.trim().trim_end_matches('/').to_string(),
        }
    }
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
    #[serde(rename = "type")]
    pub model_type: ModelType,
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
    pub price: Option<ModelPriceSection>,
    pub revision: Option<String>,
    pub dimensions: Option<u32>,
    pub document_prefix: Option<String>,
    pub query_prefix: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ModelPriceSection {
    pub input: f64,
    pub cached_input: Option<f64>,
    pub cache_write: Option<f64>,
    pub output: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ModelsSection {
    pub default: String,
    /// 主对话的模型 alias；不写跟 `default`。
    #[serde(default)]
    pub main: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct MemorySection {
    pub enabled: Option<bool>,
    pub model: Option<String>,
    pub embedding: Option<String>,
    #[serde(default)]
    pub retrieval: RetrievalSection,
    #[serde(default)]
    pub consolidate: ConsolidateSection,
    /// 会话空闲多久后提取：`"10m"`、`"90s"`、`"2h"`（§9.10）。
    pub extract_idle: Option<String>,
    pub max_observations: Option<usize>,
    /// 外部提供方（附录 G）。改了要重启。
    pub hindsight: Option<HindsightSection>,
}

/// `[memory.hindsight]`。
#[derive(Debug, Deserialize)]
pub(super) struct HindsightSection {
    pub url: String,
    /// 省略 = `komo`。
    pub bank: Option<String>,
    /// `shadow`（默认）或 `primary`。
    #[serde(default)]
    pub mode: ProviderMode,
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
            mode: self.mode,
            min_reranker,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ConsolidateSection {
    pub max_groups: Option<u32>,
    pub group_size: Option<u32>,
    pub min_similarity_pct: Option<u32>,
}

impl ConsolidateSection {
    fn into_consolidate(self) -> ConsolidateConfig {
        let base = ConsolidateConfig::default();
        ConsolidateConfig {
            max_groups: self.max_groups.unwrap_or(base.max_groups),
            group_size: self.group_size.unwrap_or(base.group_size),
            min_similarity_pct: self.min_similarity_pct.unwrap_or(base.min_similarity_pct),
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
    pub confirm_timeout_mins: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub daily_cost_usd: Option<f64>,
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
            confirm_timeout_mins: self
                .confirm_timeout_mins
                .unwrap_or(base.confirm_timeout_mins),
            max_cost_usd: self.max_cost_usd,
            daily_cost_usd: self.daily_cost_usd.unwrap_or(base.daily_cost_usd),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct CompactionSection {
    pub enabled: Option<bool>,
    pub cache_write_read_ratio: Option<f64>,
    pub cache_ttl_secs: Option<u64>,
    pub keep_recent_tokens: Option<u64>,
    pub window_reserve_tokens: Option<u64>,
    pub max_context_tokens: Option<u64>,
    pub first_compaction_scale: Option<f64>,
    pub subsequent_margin: Option<f64>,
    pub cooldown_requests: Option<u64>,
    pub memo_token_estimate: Option<u64>,
    pub background_tokens: Option<u64>,
}

impl CompactionSection {
    fn into_compaction(self) -> CompactionConfig {
        let base = CompactionConfig::default();
        CompactionConfig {
            enabled: self.enabled.unwrap_or(base.enabled),
            cache_write_read_ratio: self
                .cache_write_read_ratio
                .unwrap_or(base.cache_write_read_ratio),
            cache_ttl_secs: self.cache_ttl_secs.unwrap_or(base.cache_ttl_secs),
            keep_recent_tokens: self.keep_recent_tokens.unwrap_or(base.keep_recent_tokens),
            window_reserve_tokens: self
                .window_reserve_tokens
                .unwrap_or(base.window_reserve_tokens),
            max_context_tokens: self.max_context_tokens.unwrap_or(base.max_context_tokens),
            first_compaction_scale: self
                .first_compaction_scale
                .unwrap_or(base.first_compaction_scale),
            subsequent_margin: self.subsequent_margin.unwrap_or(base.subsequent_margin),
            cooldown_requests: self.cooldown_requests.unwrap_or(base.cooldown_requests),
            memo_token_estimate: self.memo_token_estimate.unwrap_or(base.memo_token_estimate),
            background_tokens: self.background_tokens.unwrap_or(base.background_tokens),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct RetrievalSection {
    pub mode: Option<RetrievalMode>,
    pub candidate_limit: Option<u32>,
    pub top_k: Option<u32>,
    pub max_tokens: Option<u32>,
    pub convention_tokens: Option<u32>,
    pub matter_tokens: Option<u32>,
    pub rerank: Option<bool>,
    pub rerank_shortlist: Option<u32>,
    pub min_similarity: Option<f32>,
    pub min_keyword_score: Option<f32>,
    pub min_keyword_cosine: Option<f32>,
    pub push_unattached: Option<bool>,
}

impl RetrievalSection {
    fn into_retrieval(self) -> RetrievalConfig {
        let base = RetrievalConfig::default();
        RetrievalConfig {
            mode: self.mode.unwrap_or(base.mode),
            candidate_limit: self.candidate_limit.unwrap_or(base.candidate_limit),
            top_k: self.top_k.unwrap_or(base.top_k),
            max_tokens: self.max_tokens.unwrap_or(base.max_tokens),
            convention_tokens: self.convention_tokens.unwrap_or(base.convention_tokens),
            matter_tokens: self.matter_tokens.unwrap_or(base.matter_tokens),
            rerank: self.rerank.unwrap_or(base.rerank),
            rerank_shortlist: self.rerank_shortlist.unwrap_or(base.rerank_shortlist),
            min_similarity: self.min_similarity.unwrap_or(base.min_similarity),
            min_keyword_score: self.min_keyword_score.unwrap_or(base.min_keyword_score),
            min_keyword_cosine: self.min_keyword_cosine.unwrap_or(base.min_keyword_cosine),
            push_unattached: self.push_unattached.unwrap_or(base.push_unattached),
        }
    }
}

/// `[agents.<id>]`：一个助手的长期定义（§四）。键省着写——缺的就是"用默认"。
#[derive(Debug, Default, Deserialize)]
pub(super) struct AgentSection {
    pub instructions: Option<String>,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub workspace: Option<PathBuf>,
    pub memory_scope: Option<String>,
    #[serde(default)]
    pub memory: MemoryMode,
    pub project_files: Option<bool>,
    #[serde(default)]
    pub sandbox: SandboxMode,
    pub max_cost_usd: Option<f64>,
    pub daily_cost_usd: Option<f64>,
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

fn default_enabled() -> bool {
    true
}

impl McpServerSection {
    fn into_config(self, name: &str, base: &Path) -> Result<McpServerConfig, ConfigError> {
        let invalid = |message: &str| ConfigError::Io {
            path: base.join("config.toml"),
            message: format!("[mcp.servers.{name}] {message}"),
        };
        let transport = match (self.command, self.url) {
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
                }
            }
            _ => return Err(invalid("command 与 url 要恰好写一个")),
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
        })
    }
}

impl AgentSection {
    fn into_profile(self, id: &str, base: &Path) -> Result<AgentProfile, ConfigError> {
        // 作用域写成什么样是**结构**问题，在解析这一步就报出来；"这个 id 有没有意义"
        // 属于校验。
        let memory_scope = match self.memory_scope.as_deref() {
            Some(raw) => Some(raw.trim().parse().map_err(|error: MemoryScopeParseError| {
                ConfigError::Io {
                    path: base.join("config.toml"),
                    message: format!("[agents.{id}] memory_scope {error}"),
                }
            })?),
            None => None,
        };
        Ok(AgentProfile {
            id: id.to_string(),
            instructions: self.instructions.filter(|text| !text.trim().is_empty()),
            model: self.model,
            tools: self.tools,
            skills: self.skills,
            workspace: self.workspace.map(|path| resolve(base, path)),
            memory_scope,
            memory: self.memory,
            project_files: self.project_files.unwrap_or(true),
            sandbox: self.sandbox,
            max_cost_usd: self.max_cost_usd,
            daily_cost_usd: self.daily_cost_usd,
        })
    }
}

/// `[typesafe]`：可选的判断后端（§9.4）。键省着写——默认值都在 kernel 那边。
#[derive(Debug, Default, Deserialize)]
pub(super) struct TypesafeSection {
    pub enabled: Option<bool>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub timeout_secs: Option<u64>,
}

impl TypesafeSection {
    fn into_typesafe(self) -> TypesafeConfig {
        let base = TypesafeConfig::default();
        TypesafeConfig {
            enabled: self.enabled.unwrap_or(base.enabled),
            endpoint: self.endpoint.unwrap_or(base.endpoint),
            model: self.model.unwrap_or(base.model),
            api_key: self.api_key.unwrap_or(base.api_key),
            timeout_secs: self.timeout_secs.unwrap_or(base.timeout_secs),
        }
    }
}

/// 一个退役渠道的表：故意没有字段（见 [`FileConfig::channels`]）。
#[derive(Debug, Default, Deserialize)]
pub(super) struct RetiredChannelSection {}

// ---------------------------------------------------------------- 装配

/// 两个来源文件的位置。退役的 `policy.toml` 不在这里：热重载不看它（§7），它还在时
/// 只在加载时报一句警告（`config::retired_policy`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub config: PathBuf,
    pub env: PathBuf,
}

impl Sources {
    pub fn under(home: &Path) -> Self {
        Sources {
            config: home.join("config.toml"),
            env: home.join(".env"),
        }
    }

    pub fn all(&self) -> [&Path; 2] {
        [&self.config, &self.env]
    }

    /// 存在的那些文件的 mtime——`komo doctor` 与 `changed_since` 比的就是它（§3）。
    pub fn stamps(&self) -> Vec<SourceFile> {
        self.all()
            .into_iter()
            .filter_map(|path| {
                let mtime = std::fs::metadata(path).ok()?.modified().ok()?;
                Some(SourceFile {
                    path: path.to_path_buf(),
                    // jiff 只表示 -9999..=9999 年；越界的 mtime 只可能是坏时钟，按纪元算，文件照样列出。
                    mtime: Timestamp::try_from(mtime).unwrap_or(Timestamp::UNIX_EPOCH),
                })
            })
            .collect()
    }
}

/// `[agents.<id>]` → [`AgentConfig`]。
///
/// **没有隐含默认**：一个 Agent 都没声明时这里不编一个出来，而是报"配置不完整"；`default_agent`
/// 指向不存在的 id 同样报错。两句话都要指出**该写什么**，否则操作者只知道"不行"。
fn build_agents(
    default_agent: Option<String>,
    sections: BTreeMap<String, AgentSection>,
    base: &Path,
) -> Result<AgentConfig, ConfigError> {
    let source = base.join("config.toml");
    if sections.is_empty() {
        return Err(ConfigError::Missing {
            key: KeyPath::new("agents"),
            file: source,
            message: "至少要声明一个 Agent，而且要写在**文件最前面**（任何 `[section]` 之前——TOML 的表会把它后面的键吞进去）：\n\n  default_agent = \"assistant\"\n\n  [agents.assistant]\n  instructions = \"…\""
                .into(),
        });
    }
    let mut agents = BTreeMap::new();
    for (id, section) in sections {
        if id.trim().is_empty() {
            return Err(ConfigError::Missing {
                key: KeyPath::new("agents"),
                file: source,
                message: "Agent 的 id 不能是空的（`[agents.<id>]`）".into(),
            });
        }
        agents.insert(id.clone(), section.into_profile(&id, base)?);
    }
    let default_agent = default_agent.unwrap_or_else(|| {
        // 只有一个 Agent 时它就是默认——这不是"隐含默认"，是无歧义。
        if agents.len() == 1 {
            agents.keys().next().expect("刚判过非空").clone()
        } else {
            String::new()
        }
    });
    Ok(AgentConfig {
        default_agent,
        agents,
    })
}

/// 相对路径按**配置文件所在目录**解析（§12）。
fn resolve(base: &Path, path: PathBuf) -> PathBuf {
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
) -> Result<ConfigSnapshot, ConfigError> {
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
        oidc: file.auth.oidc.map(OidcSection::into_config),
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

    let mcp = file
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

    let Some(models) = file.models else {
        return Err(ConfigError::Missing {
            key: KeyPath::new("models"),
            file: sources.config.clone(),
            message: "没有 [models] 段：需要用 default 指定主模型 alias".into(),
        });
    };
    let mut model_catalog = assemble_catalog(
        file.model_providers,
        file.model,
        models.default,
        &sources.config,
    )?;
    if let Some(alias) = models
        .main
        .as_deref()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
    {
        if model_catalog.completion(alias).is_none() {
            return Err(ConfigError::Missing {
                key: KeyPath::new("models.main"),
                file: sources.config.clone(),
                message: format!("`{alias}` 不是一个已配置的 completion 模型"),
            });
        }
        model_catalog.main = Some(alias.to_string());
    }
    let model = model_catalog
        .completion(&model_catalog.default)
        .cloned()
        .ok_or_else(|| ConfigError::Missing {
            key: KeyPath::new("models.default"),
            file: sources.config.clone(),
            message: format!(
                "`{}` 不是一个已配置的 completion 模型",
                model_catalog.default
            ),
        })?;

    // memory.model 省略时继承 default alias；显式写时必须引用 completion。
    let memory_alias = file
        .memory
        .model
        .as_deref()
        .unwrap_or(&model_catalog.default);
    let memory_model = model_catalog
        .completion(memory_alias)
        .cloned()
        .ok_or_else(|| ConfigError::Missing {
            key: KeyPath::new("memory.model"),
            file: sources.config.clone(),
            message: format!("`{memory_alias}` 不是一个已配置的 completion 模型"),
        })?;
    let memory_embedding =
        match file.memory.embedding.as_deref() {
            Some(alias) => Some(model_catalog.embedding(alias).cloned().ok_or_else(|| {
                ConfigError::Missing {
                    key: KeyPath::new("memory.embedding"),
                    file: sources.config.clone(),
                    message: format!("`{alias}` 不是一个已配置的 embedding 模型"),
                }
            })?),
            None => None,
        };

    let defaults = MemoryConfig::default_extraction();
    let extract_idle_secs = match file.memory.extract_idle.as_deref() {
        Some(raw) => parse_idle_secs(raw).ok_or_else(|| ConfigError::Parse {
            file: sources.config.clone(),
            message: format!("memory.extract_idle `{raw}` 要写成 \"10m\" / \"90s\" / \"2h\""),
        })?,
        None => defaults.0,
    };
    let memory = MemoryConfig {
        enabled: file.memory.enabled.unwrap_or(true),
        model: memory_model,
        embedding: memory_embedding,
        retrieval: file.memory.retrieval.into_retrieval(),
        consolidate: file.memory.consolidate.into_consolidate(),
        extract_idle_secs,
        max_observations: file.memory.max_observations.unwrap_or(defaults.1),
    };

    let mut credentials = credential_fingerprints(&model_catalog, secrets, &data_dir);
    // OIDC 客户端密钥在不在，由 `validate` 靠这一行回答（值不进快照）。
    if let Some(oidc) = &start_only.oidc {
        credentials.extend(secrets.fingerprints([oidc.client_secret_env.as_str()]));
    }

    Ok(ConfigSnapshot {
        start_only,
        model_catalog,
        model,
        memory,
        agent: build_agents(file.default_agent, file.agents, &base)?,
        typesafe: file.typesafe.into_typesafe(),
        execution: file.execution.into_execution(),
        compaction: file.compaction.into_compaction(),
        paths,
        mcp,
        credentials,
        loaded_at: now,
        sources: sources.stamps(),
    })
}

fn assemble_catalog(
    providers: BTreeMap<String, ModelProviderSection>,
    models: BTreeMap<String, ModelSection>,
    default: String,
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
        let entry = match section.model_type {
            ModelType::Completion => CatalogModel::Completion {
                name,
                model_provider,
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
            },
            ModelType::Embedding => CatalogModel::Embedding {
                name,
                model_provider,
                config: EmbeddingConfig {
                    model: common,
                    revision: section.revision,
                    dimensions: section.dimensions,
                    document_prefix: section.document_prefix,
                    query_prefix: section.query_prefix,
                },
            },
        };
        entries.insert(alias, entry);
    }

    Ok(ModelCatalog {
        default: default.trim().to_string(),
        main: None,
        entries,
    })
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

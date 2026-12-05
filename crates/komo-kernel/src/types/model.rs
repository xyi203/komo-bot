//! 模型角色、effort 与向量空间（§13.3、§9.5）。

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::digest::ContentHash;

/// 三个角色各自独立解析配置，不互相继承运行时覆盖（§13.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    /// 对话、计划、tool call 与任务输出。Session / Cron 可覆盖本角色。
    Main,
    /// 记忆提取、去重和冲突整理。
    Memory,
    /// 记忆文本与检索查询的向量生成。不继承聊天模型。
    Embedding,
}

impl ModelRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelRole::Main => "models.default",
            ModelRole::Memory => "memory.model",
            ModelRole::Embedding => "memory.embedding",
        }
    }
}

/// 配置目录里一项模型的用途。用途与线上的具体协议是两件事：生成模型可以走
/// Chat Completions 或 Responses，向量模型可以走 OpenAI `/embeddings` 或 Ollama
/// `/api/embed`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelType {
    Completion,
    Embedding,
}

/// 模型目录里的一项。配置文件里的 provider 继承已经在进入快照前解析完；运行时拿到
/// 的永远是完整配置，不需要再知道继承规则。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CatalogModel {
    Completion {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_provider: Option<String>,
        config: ModelConfig,
    },
    Embedding {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_provider: Option<String>,
        config: EmbeddingConfig,
    },
}

impl CatalogModel {
    pub fn model_type(&self) -> ModelType {
        match self {
            CatalogModel::Completion { .. } => ModelType::Completion,
            CatalogModel::Embedding { .. } => ModelType::Embedding,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            CatalogModel::Completion { name, .. } | CatalogModel::Embedding { name, .. } => name,
        }
    }

    pub fn model_provider(&self) -> Option<&str> {
        match self {
            CatalogModel::Completion { model_provider, .. }
            | CatalogModel::Embedding { model_provider, .. } => model_provider.as_deref(),
        }
    }

    pub fn common(&self) -> &ModelConfig {
        match self {
            CatalogModel::Completion { config, .. } => config,
            CatalogModel::Embedding { config, .. } => &config.model,
        }
    }

    pub fn completion(&self) -> Option<&ModelConfig> {
        match self {
            CatalogModel::Completion { config, .. } => Some(config),
            CatalogModel::Embedding { .. } => None,
        }
    }

    pub fn embedding(&self) -> Option<&EmbeddingConfig> {
        match self {
            CatalogModel::Completion { .. } => None,
            CatalogModel::Embedding { config, .. } => Some(config),
        }
    }
}

/// `model.<alias>` 的完整目录，以及 `[models].default` 指向的默认生成模型（`main` 只管主对话）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    pub default: String,
    /// `[models] main`：主对话这一段会话用的 completion alias；没写 = 跟 `default`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(default)]
    pub entries: BTreeMap<String, CatalogModel>,
}

impl ModelCatalog {
    pub fn get(&self, alias: &str) -> Option<&CatalogModel> {
        self.entries.get(alias)
    }

    pub fn completion(&self, alias: &str) -> Option<&ModelConfig> {
        self.get(alias).and_then(CatalogModel::completion)
    }

    pub fn completion_mut(&mut self, alias: &str) -> Option<&mut ModelConfig> {
        match self.entries.get_mut(alias) {
            Some(CatalogModel::Completion { config, .. }) => Some(config),
            _ => None,
        }
    }

    pub fn embedding(&self, alias: &str) -> Option<&EmbeddingConfig> {
        self.get(alias).and_then(CatalogModel::embedding)
    }

    pub fn embedding_mut(&mut self, alias: &str) -> Option<&mut EmbeddingConfig> {
        match self.entries.get_mut(alias) {
            Some(CatalogModel::Embedding { config, .. }) => Some(config),
            _ => None,
        }
    }

    pub fn completions(&self) -> impl Iterator<Item = (&str, &CatalogModel)> {
        self.entries
            .iter()
            .filter(|(_, model)| model.model_type() == ModelType::Completion)
            .map(|(alias, model)| (alias.as_str(), model))
    }
}

impl fmt::Display for ModelRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一档推理强度。
///
/// §13.3：「low / medium / high / max 等值不是所有模型共享的固定集合」，所以这是一个
/// 规范化过的字符串而不是封闭枚举——把它写死成五个变体，等于替每个后来的模型宣布
/// 它支持哪几档。常量给出常见的几档，适配器按目标模型的能力声明校验。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(transparent)]
pub struct Effort(String);

impl Effort {
    pub const NONE: &'static str = "none";
    pub const LOW: &'static str = "low";
    pub const MEDIUM: &'static str = "medium";
    pub const HIGH: &'static str = "high";
    pub const MAX: &'static str = "max";

    /// 规范化：去空白、小写。
    pub fn new(raw: impl AsRef<str>) -> Self {
        Self(raw.as_ref().trim().to_ascii_lowercase())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 一次请求**实际**用了什么强度，记进日志用（§13.3 最后一段）。
///
/// 「未配置」和「显式 none」不是一回事：未配置时不发送 effort 字段，由服务端采用默认
/// 行为，日志只能记"服务端默认"，不能虚构当时采用的强度。
/// **邻接标记，不是内部标记。**`Explicit` 装的是一个 newtype（序列化成字符串），而
/// serde 的内部标记（`tag = "kind"` 单独用）序列化不了"装着字符串的 newtype 变体"——
/// 它会在运行时报 `cannot serialize tagged newtype variant`。`content = "effort"` 把值
/// 放进自己的一格，于是 `{"kind":"explicit","effort":"low"}` 写得出也读得回，而
/// `ProviderDefault` 仍然是 `{"kind":"provider_default"}`，与之前逐字一致（那是唯一
/// 写得出去过的形态，所以这不是一次线上格式变更）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "effort", rename_all = "snake_case")]
pub enum EffortSetting {
    /// 没有配置：请求里不带这个字段。
    ProviderDefault,
    Explicit(Effort),
}

impl EffortSetting {
    pub fn from_option(effort: Option<Effort>) -> Self {
        match effort {
            Some(e) => EffortSetting::Explicit(e),
            None => EffortSetting::ProviderDefault,
        }
    }

    pub fn as_option(&self) -> Option<&Effort> {
        match self {
            EffortSetting::ProviderDefault => None,
            EffortSetting::Explicit(e) => Some(e),
        }
    }
}

/// 模型按百万 token 计的美元单价（USD / 1M tokens）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ModelPrice {
    pub input: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    pub output: f64,
}

impl ModelPrice {
    /// 按单次或累计用量计算美元成本；用量未知返回 `None`。
    pub fn cost_usd(&self, usage: &TokenUsage) -> Option<f64> {
        if usage.is_unknown() {
            return None;
        }
        let cached = usage.cache_read.unwrap_or(0);
        let written = usage.cache_write.unwrap_or(0);
        let uncached = usage
            .input
            .unwrap_or(0)
            .saturating_sub(cached)
            .saturating_sub(written);
        let output = usage.output.unwrap_or(0);
        let cached_rate = self.cached_input.unwrap_or(self.input);
        let write_rate = self.cache_write.unwrap_or(self.input);
        Some(
            (uncached as f64 * self.input
                + cached as f64 * cached_rate
                + written as f64 * write_rate
                + output as f64 * self.output)
                / 1_000_000.0,
        )
    }
}

/// 所有模型角色复用的公共字段（§13.3）。凭证只以**变量名**出现。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// 凭证所在的环境变量名。值不在快照里。与 `auth` 互斥：配了 `auth` 就不读这个变量
    /// （允许留空串），凭证从 `auth` 指的那条路取（§13.3）。
    pub api_key_env: String,
    /// 凭证来源不是 `.env` 里的一个变量，而是别的机制（目前只有 `"chatgpt"`：ChatGPT
    /// 账号 OAuth，供 Codex 模型用）。未知取值在校验阶段报出来，不在解析阶段拒绝——
    /// 和 `provider` 未知协议同一个口径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 操作者显式声明这个模型支持哪些档位。
    ///
    /// §13.3 的「能力未知：需要显式能力声明或在实际启用前完成最小探测。无法确定时拒绝
    /// 该显式参数」——这就是那个显式声明。`None` **不是"没有档位"**，而是"没人在配置
    /// 里说过，问适配器自己的内建表去"；写成空 `Vec` 才是"这个模型一档都不支持"。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<Effort>>,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// 目录里 `model.<alias>.context_window`，解析 alias 时一并带上；随 `run.accepted`
    /// 的快照冻结，Run 用它开始时的那个窗口。Embedding 永远是 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 百万 token 美元单价；未配时不显示成本、不做成本上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPrice>,
}

impl ModelConfig {
    /// 配置里这个 effort 立不立得住。`efforts` 没声明就答 `None`——**不是 `true`**：
    /// 「无法确定时拒绝该显式参数」，由适配器拿自己的能力表来答。
    pub fn declares_effort(&self, effort: &Effort) -> Option<bool> {
        self.efforts
            .as_ref()
            .map(|declared| declared.contains(effort))
    }
}

fn default_timeout_secs() -> u64 {
    120
}

/// Embedding 在公共字段之外多出的三项（§13.3、§9.5）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingConfig {
    #[serde(flatten)]
    pub model: ModelConfig,
    /// 服务端同名模型的权重版本，由操作者指定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// 省略时使用模型返回的维度，校验后固定到索引代次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u32>,
    /// 文档侧的输入前缀，例如 e5 的 `passage: `、bge 的 `Represent this sentence…`。
    ///
    /// §9.5：「查询与文档必须使用同一空间规定的模型与**各自**输入规则」，而这两条规则
    /// 进空间指纹——同一个模型换了前缀就是另一个空间，旧向量不能拿来比。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_prefix: Option<String>,
    /// 查询侧的输入前缀，例如 e5 的 `query: `。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_prefix: Option<String>,
}

/// 向量空间指纹（§9.5）。同维度不代表同一空间；凭证值不进入指纹。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct EmbeddingSpace {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub dimensions: u32,
    /// 文本预处理版本。
    pub preprocessing: String,
    /// 文档 / 查询各自的前缀规则。
    #[serde(default)]
    pub document_prefix: String,
    #[serde(default)]
    pub query_prefix: String,
    pub normalized: bool,
    pub distance: DistanceRule,
    /// 影响向量生成的 effort（接口支持时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
}

impl EmbeddingSpace {
    /// 指纹：整份结构的规范化哈希。两个空间只要有一个字段不同就不是同一个空间。
    pub fn fingerprint(&self) -> ContentHash {
        ContentHash::of_json(self).expect("EmbeddingSpace 的每个字段都可序列化")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DistanceRule {
    Cosine,
}

/// 文档侧还是查询侧——两者的输入规则不同，必须用同一空间规定的那一套（§9.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Document,
    Query,
}

/// 一条向量。存储时是 f32 + 维度 + 代次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vector(pub Vec<f32>);

impl Vector {
    pub fn dimensions(&self) -> usize {
        self.0.len()
    }

    /// 校验：维度对得上、数值有限、范数非零（§9.5）。截断或结构错误的向量不接受。
    pub fn is_usable(&self, expected_dimensions: u32) -> bool {
        self.0.len() == expected_dimensions as usize
            && self.0.iter().all(|v| v.is_finite())
            && self.0.iter().any(|v| *v != 0.0)
    }
}

/// 一次模型往返的用量。结果与用量都未知时保留未知标记，不能当成零（§8.5）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    /// 整个提示的 token 数，**含**缓存读写的部分。各家口径不一（Anthropic 报三个互斥的
    /// 数，OpenAI 报总数、缓存是其中一部分），driver 统一成总数，`cache_*` 才是它的子集。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    /// `output` 里推理的部分（OpenAI 的 `reasoning_tokens`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
    /// `input` 里由前缀缓存供给的部分。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    /// `input` 里这次写进前缀缓存的部分（只有 Anthropic 报）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
}

impl TokenUsage {
    /// 用量未知——不是零。
    pub fn is_unknown(&self) -> bool {
        self.input.is_none()
            && self.output.is_none()
            && self.reasoning.is_none()
            && self.cache_read.is_none()
            && self.cache_write.is_none()
    }

    /// 累加另一份用量；两边都没报的项保持 `None`。
    pub fn add(&mut self, other: &TokenUsage) {
        fn merge(acc: &mut Option<u64>, more: Option<u64>) {
            if let Some(more) = more {
                *acc = Some(acc.unwrap_or(0).saturating_add(more));
            }
        }
        merge(&mut self.input, other.input);
        merge(&mut self.output, other.output);
        merge(&mut self.reasoning, other.reasoning);
        merge(&mut self.cache_read, other.cache_read);
        merge(&mut self.cache_write, other.cache_write);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run 行与 `run.accepted` 里存着的模型快照：没有 `context_window` 的配置写出来必须与
    /// 加这个字段之前逐字节相同，旧快照读回来就是 `None`。
    #[test]
    fn a_model_config_without_a_context_window_serializes_as_before() {
        const BEFORE: &str = r#"{"provider":"test","base_url":"memory://test","model":"m","api_key_env":"K","timeout_secs":30}"#;
        let config = ModelConfig {
            provider: "test".into(),
            base_url: "memory://test".into(),
            model: "m".into(),
            api_key_env: "K".into(),
            auth: None,
            effort: None,
            efforts: None,
            timeout_secs: 30,
            context_window: None,
            price: None,
        };
        assert_eq!(serde_json::to_string(&config).unwrap(), BEFORE);
        assert_eq!(serde_json::from_str::<ModelConfig>(BEFORE).unwrap(), config);

        let windowed = ModelConfig {
            context_window: Some(200_000),
            ..config
        };
        let text = serde_json::to_string(&windowed).unwrap();
        assert!(
            text.ends_with(r#""timeout_secs":30,"context_window":200000}"#),
            "{text}"
        );
        assert_eq!(
            serde_json::from_str::<ModelConfig>(&text).unwrap(),
            windowed
        );
    }

    #[test]
    fn effort_is_normalized() {
        assert_eq!(Effort::new(" High ").as_str(), "high");
    }

    #[test]
    fn unset_effort_is_not_the_same_as_explicit_none() {
        let unset = EffortSetting::from_option(None);
        let explicit_none = EffortSetting::from_option(Some(Effort::new(Effort::NONE)));
        assert_ne!(unset, explicit_none);
        assert!(unset.as_option().is_none());
        assert_eq!(explicit_none.as_option().map(|e| e.as_str()), Some("none"));
    }

    /// 两个变体都要**写得出去、读得回来**。
    ///
    /// `Explicit` 曾经写不出去：内部标记 + 装着字符串的 newtype 变体，serde 在运行时
    /// 报错，于是任何带 effort 的 `ExtractionMetadata` 都存不进 `memory_items`。回归就
    /// 是这一条。
    #[test]
    fn both_effort_settings_survive_a_json_round_trip() {
        for setting in [
            EffortSetting::ProviderDefault,
            EffortSetting::Explicit(Effort::new("low")),
        ] {
            let json = serde_json::to_string(&setting).expect("写得出去");
            let back: EffortSetting = serde_json::from_str(&json).expect("读得回来");
            assert_eq!(back, setting, "{json}");
        }
        // 「未配置」那一格的写法与从前逐字一致——它是唯一写得出去过的形态。
        assert_eq!(
            serde_json::to_string(&EffortSetting::ProviderDefault).unwrap(),
            r#"{"kind":"provider_default"}"#
        );
    }

    #[test]
    fn spaces_with_the_same_dimensions_but_different_models_are_different() {
        let base = EmbeddingSpace {
            provider: "openai_compatible".into(),
            endpoint: "https://e/v1".into(),
            model: "a".into(),
            revision: None,
            dimensions: 1024,
            preprocessing: "v1".into(),
            document_prefix: String::new(),
            query_prefix: String::new(),
            normalized: true,
            distance: DistanceRule::Cosine,
            effort: None,
        };
        let mut other = base.clone();
        other.model = "b".into();
        assert_ne!(base.fingerprint(), other.fingerprint());

        let mut same_model_new_weights = base.clone();
        same_model_new_weights.revision = Some("2026-09".into());
        assert_ne!(base.fingerprint(), same_model_new_weights.fingerprint());
    }

    #[test]
    fn an_undeclared_effort_list_is_not_an_empty_one() {
        let mut config = ModelConfig {
            provider: "openai_compatible".into(),
            base_url: "https://x/v1".into(),
            model: "m".into(),
            api_key_env: "K".into(),
            auth: None,
            effort: None,
            efforts: None,
            timeout_secs: 120,
            context_window: None,
            price: None,
        };
        assert_eq!(
            config.declares_effort(&Effort::new("high")),
            None,
            "没人声明过，配置说不出话，问适配器去"
        );

        config.efforts = Some(vec![]);
        assert_eq!(
            config.declares_effort(&Effort::new("high")),
            Some(false),
            "空表是「一档都不支持」"
        );

        config.efforts = Some(vec![Effort::new("low"), Effort::new("high")]);
        assert_eq!(config.declares_effort(&Effort::new("high")), Some(true));
        assert_eq!(config.declares_effort(&Effort::new("max")), Some(false));
    }

    #[test]
    fn a_model_written_before_efforts_existed_reads_as_undeclared() {
        let json = r#"{"provider":"p","base_url":"u","model":"m","api_key_env":"K"}"#;
        let config: ModelConfig = serde_json::from_str(json).unwrap();
        assert!(config.efforts.is_none());
        assert!(config.auth.is_none());
        assert_eq!(config.timeout_secs, 120);
    }

    #[test]
    fn changing_an_input_prefix_changes_the_space() {
        let base = EmbeddingSpace {
            provider: "p".into(),
            endpoint: "https://e/v1".into(),
            model: "e5".into(),
            revision: None,
            dimensions: 1024,
            preprocessing: "v1".into(),
            document_prefix: "passage: ".into(),
            query_prefix: "query: ".into(),
            normalized: true,
            distance: DistanceRule::Cosine,
            effort: None,
        };
        let mut swapped = base.clone();
        swapped.query_prefix = String::new();
        assert_ne!(
            base.fingerprint(),
            swapped.fingerprint(),
            "前缀是空间的一部分，不是调用处的装饰"
        );
    }

    #[test]
    fn a_truncated_or_zero_vector_is_not_usable() {
        assert!(Vector(vec![0.1, 0.2]).is_usable(2));
        assert!(!Vector(vec![0.1]).is_usable(2), "维度不符");
        assert!(!Vector(vec![0.0, 0.0]).is_usable(2), "零范数");
        assert!(!Vector(vec![f32::NAN, 0.2]).is_usable(2), "非有限数值");
    }

    #[test]
    fn unknown_usage_is_not_zero() {
        assert!(TokenUsage::default().is_unknown());
        assert!(
            !TokenUsage {
                input: Some(0),
                ..Default::default()
            }
            .is_unknown()
        );
    }
}

//! 钩子（`docs/storage-durable.md` §12.3 的 `prepareRequest`）：runtime 里定义，D5 由 gateway
//! 实现，D4b 用测试替身。
//!
//! 给定 conversation（和已提交的上下文），钩子返回系统段、工具与能力面、模型配置与预算。
//! **runtime 不依赖 komo-agent**，所以"装配上下文"（Profile、skills、记忆段、Profile → 能力面
//! 选择）都在钩子背后；这里只定义它交回来的值。
//!
//! 每个决定点都按当前配置重新问一次（"names resolved at each use"，spec §7.1）：生成任务的
//! `prepare` 问 [`AgentHooks::setup`]，`request` 的图片解析与工具任务的 `call` / `execute` 问
//! [`AgentHooks::tools`]。已经开始的 `request` 用 checkpoint 里冻结的模型与预算。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::durable::{ContextView, ConversationId, EntryRecord, Message, SubmissionId};
use komo_kernel::projection::ProjectionContext;
use komo_kernel::traits::{Tool, ToolOutputStore};
use komo_kernel::types::agent::SandboxMode;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::ModelConfig;
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::resource::ResourceMounts;
use komo_kernel::types::surface::AgentSurface;
use komo_kernel::types::tool::{InterjectSignal, ToolDefinition, WorkspaceRoot};
use serde::{Deserialize, Serialize};

use super::compaction::{CompactionSetup, SummaryPrompt};
use super::orchestration::{NoOrchestration, OrchestrationHooks};
use crate::durable::EntryDraft;
use komo_llm::ImageResolver;
use komo_tools::recovery::{IdentityProbe, ProcessProbe};

/// 钩子的失败。
#[derive(Debug, Clone, thiserror::Error)]
pub enum HookError {
    /// 没有可用的模型：这一轮的输入以 `no_model` 收场（spec §8.3）。
    #[error("{0}")]
    NoModel(String),
    /// 别的失败：只让调用它的任务 `faulted`。
    #[error("{0}")]
    Failed(String),
}

/// 已经渲染好的一个系统段（带不带标签由钩子决定，spec §7.4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSection {
    pub key: String,
    pub text: String,
}

impl PromptSection {
    pub fn new(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
        }
    }
}

/// 模型请求的有界退避（§8.5；可序列化：它随 `request` 的 checkpoint 冻结）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryPolicy {
    /// 最多请求几次（含第一次）：到了就是 failed，不是无限循环。
    pub max_attempts: u32,
    pub base_ms: u64,
    pub max_wait_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        // 2s 起步、单次封顶 60s、第 10 次失败才放弃：连续退避约 5 分钟（2+4+8+16+32+60×4）。
        // 中转站"No available accounts"这类 503 半分钟内常常还没恢复。
        Self {
            max_attempts: 10,
            base_ms: 2_000,
            max_wait_ms: 60_000,
        }
    }
}

impl RetryPolicy {
    /// 第 `attempt` 次（从 1 数）失败之后等多久：`base * 2^(attempt-1)`，封顶 `max_wait`。
    pub fn delay_ms(&self, attempt: u32) -> u64 {
        self.base_ms
            .saturating_mul(1u64 << attempt.saturating_sub(1).min(16))
            .min(self.max_wait_ms)
    }

    /// 第 `attempt` 次失败之后还允许再来一次吗。
    pub fn allows_another(&self, attempt: u32) -> bool {
        attempt < self.max_attempts
    }
}

/// 一次 Run 的预算（§6；总轮数默认不设上限）。**重启不重置**：计数在 `komo.live.run`。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBudget {
    /// 这条 Run 最多跑几轮模型；`None` = 不设。
    pub max_rounds: Option<u32>,
    /// 这条 Run 的 token 上限（输入 + 输出）；`None` = 不设。
    pub max_tokens: Option<u64>,
    pub retry: RetryPolicy,
}

/// 工具执行的环境：由 Gateway 装配，**不能由模型参数提升**（§4）。
#[derive(Clone)]
pub struct ToolEnv {
    pub session: SessionId,
    pub source: PlanSource,
    pub cwd: PathBuf,
    pub roots: Vec<WorkspaceRoot>,
    pub mounts: ResourceMounts,
    /// 工具结果怎么投影给模型（§8.3）；收尾时算一次，存进结果 entry。
    pub projection: ProjectionContext,
    pub call_timeout: Duration,
    pub detach_after: Option<Duration>,
    /// 用户插话的旗子（`docs/slim.md` §5）：gateway 在用户往忙着的对话会话里插话时举起它，前台
    /// 的长 `bash` 提前转后台。`None` = 没人会举（任务会话、cron、测试替身）；嵌套调用不用它。
    pub interjected: Option<InterjectSignal>,
    /// 对话会话里直接受理的 Run（`bash` 拒绝 10 秒以上的 `sleep`）。不是的（任务会话、cron）
    /// 一律无人值守：被点名的对外工具直接拒绝（`docs/confirm.md`）。
    pub conversation: bool,
    /// 这个 Session 的工具输出目录（`tool-output/{conversation}/{tool_task}/{attempt}/`）。
    pub outputs: Arc<dyn ToolOutputStore>,
    /// 图片引用 → 字节（组请求时读回，§3.5）。
    pub images: Option<Arc<dyn ImageResolver>>,
    /// 当前执行 Agent 的沙箱档位（`docs/lean.md` §2.3）。
    pub sandbox: SandboxMode,
    /// 是否是「主动看看」的只读 Run（`docs/lean.md` §7.8）。
    pub look_around: bool,
    /// `codemode` 脚本的墙钟上限（按会话类型，`docs/lean.md` §2.1）。
    pub script: ScriptLimits,
}

/// `codemode` 的 `timeout_s` 上限：home 会话与 worker 会话各一个（`[execution]
/// script_timeout_max_secs` / `worker_script_timeout_max_secs`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptLimits {
    /// `timeout_s` 省略时用的时长（home 45 秒、worker 600 秒，不超过 `max`）。
    pub default: Duration,
    pub max: Duration,
    /// 这个会话是 worker（没人在等，拆小或交回「受阻」），不是 home。
    pub worker: bool,
}

impl ScriptLimits {
    pub fn home() -> Self {
        Self {
            default: Duration::from_secs(komo_kernel::types::plan::DEFAULT_SCRIPT_TIMEOUT_SECS),
            max: Duration::from_secs(
                komo_kernel::protocol::config::DEFAULT_SCRIPT_TIMEOUT_MAX_SECS,
            ),
            worker: false,
        }
    }

    pub fn worker() -> Self {
        Self {
            default: Duration::from_secs(
                komo_kernel::types::plan::DEFAULT_WORKER_SCRIPT_TIMEOUT_SECS,
            ),
            max: Duration::from_secs(
                komo_kernel::protocol::config::DEFAULT_WORKER_SCRIPT_TIMEOUT_MAX_SECS,
            ),
            worker: true,
        }
    }

    /// 按会话类型与配置的上限组一份：默认值不超过上限。
    pub fn for_session(worker: bool, max_secs: u64) -> Self {
        let default = if worker {
            komo_kernel::types::plan::DEFAULT_WORKER_SCRIPT_TIMEOUT_SECS
        } else {
            komo_kernel::types::plan::DEFAULT_SCRIPT_TIMEOUT_SECS
        };
        Self {
            default: Duration::from_secs(default.min(max_secs)),
            max: Duration::from_secs(max_secs),
            worker,
        }
    }
}

impl std::fmt::Debug for ToolEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolEnv")
            .field("session", &self.session)
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

/// 这次运行的工具表：实现、能力面（允许哪些名字）与执行环境。
#[derive(Clone)]
pub struct ToolSet {
    tools: Arc<BTreeMap<String, Arc<dyn Tool>>>,
    surface: AgentSurface,
    pub env: ToolEnv,
    /// 除 `codemode` 以外能直接调的那一个（[`Self::driven`]）。
    driver: Option<String>,
    #[cfg(any(test, feature = "test-support"))]
    scripted: bool,
}

impl ToolSet {
    pub fn new(tools: Vec<Arc<dyn Tool>>, surface: AgentSurface, env: ToolEnv) -> Self {
        Self::from_catalog(
            Arc::new(
                tools
                    .into_iter()
                    .map(|tool| (tool.definition().name, tool))
                    .collect(),
            ),
            surface,
            env,
        )
    }

    pub fn from_catalog(
        tools: Arc<BTreeMap<String, Arc<dyn Tool>>>,
        surface: AgentSurface,
        env: ToolEnv,
    ) -> Self {
        Self {
            tools,
            surface,
            env,
            driver: None,
            #[cfg(any(test, feature = "test-support"))]
            scripted: false,
        }
    }

    /// 由外部 agent 驱动的对话（`docs/acp.md` §6）：只有这一个工具，一次调用就是那个 agent 的一整轮。
    /// 它和别的工具一样先提交意图、重启不重跑；不声明给模型，因为没有模型在挑工具。
    pub fn driven(tool: Arc<dyn Tool>, env: ToolEnv) -> Self {
        let name = tool.definition().name;
        let mut set = Self::new(vec![tool], AgentSurface::new([name.clone()]), env);
        set.driver = Some(name);
        set
    }

    pub(super) fn is_driver(&self, name: &str) -> bool {
        self.driver.as_deref() == Some(name)
    }

    pub fn surface(&self) -> &AgentSurface {
        &self.surface
    }

    /// 能力边界**先于**"有没有这个工具"（§4 末）：不在能力面里就等于不认识这个名字。
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        if self.surface.allows(name) {
            self.tools.get(name)
        } else {
            None
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scripted(mut self) -> Self {
        self.scripted = true;
        self
    }

    pub(super) fn direct_names(&self) -> Vec<String> {
        #[cfg(any(test, feature = "test-support"))]
        if self.scripted {
            return self.surface.names().to_vec();
        }
        self.definitions().into_iter().map(|d| d.name).collect()
    }

    pub fn for_call(&self, name: &str, nested: bool) -> Option<&Arc<dyn Tool>> {
        use komo_tools::tools::codemode::{CODEMODE_TOOL, NOT_IN_SCRIPTS};
        #[cfg(any(test, feature = "test-support"))]
        if self.scripted && !nested {
            return self.get(name);
        }
        if nested {
            self.get(CODEMODE_TOOL)?;
            if NOT_IN_SCRIPTS.contains(&name) {
                return None;
            }
        } else if name != CODEMODE_TOOL && !self.is_driver(name) {
            return None;
        }
        self.get(name)
    }

    pub fn full_script(&self) -> bool {
        ["read", "edit", "bash"]
            .iter()
            .all(|name| self.for_call(name, true).is_some())
    }

    /// 交给模型的工具声明只有 codemode，脚本入口按实际能力面列出。
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        let Some(tool) = self.get(komo_tools::tools::codemode::CODEMODE_TOOL) else {
            return Vec::new();
        };
        let mut definition = tool.definition();
        if !self.full_script() {
            let mut entries = Vec::new();
            for (name, usage) in [
                ("read", "read(path) 读文件"),
                ("edit", "edit({path, edits}) 编辑文件"),
                ("bash", "$`命令` 执行 shell"),
            ] {
                if self.for_call(name, true).is_some() {
                    entries.push(usage);
                }
            }
            if self.surface.names().iter().any(|name| {
                self.for_call(name, true)
                    .is_some_and(|tool| tool.namespace().is_some())
            }) {
                entries.push("await api(关键词) 查询外部服务，再用 tools 调用");
            }
            let entries = if entries.is_empty() {
                "无".into()
            } else {
                entries.join("、")
            };
            definition.description = format!(
                "写一段 TypeScript / JavaScript 脚本，顶层可用 await 和 return。description 简述目的，text(value) 输出结果。可用的宿主入口：{entries}。"
            );
        }
        vec![definition]
    }

    /// 同一轮里能不能和后面的调用同时在飞（§6："只读的并行，有副作用的与 codemode 顺序"）。
    /// 工具要等 `prepare` 才知道自己的计划是不是只读，但一轮要在**建任务之前**就分好组，
    /// 所以按工具现在声明的重放策略近似（[`Tool::parallel_for`]，一个工具里读写混着的看参数）：
    /// `replay = safe`（读、搜索）且不是 codemode 的算只读。
    /// 工具表里没有的名字不挡别人（它会立刻被拒）。
    pub fn parallel_safe(&self, name: &str, args: &serde_json::Value) -> bool {
        match self.get(name) {
            None => true,
            Some(tool) => {
                name != komo_tools::tools::codemode::CODEMODE_TOOL && tool.parallel_for(args)
            }
        }
    }
}

/// `prepare` 要的全部：钩子在每一轮生成之前交回来。
#[derive(Clone)]
pub struct AgentSetup {
    /// 系统段，按渲染次序（spec §7.4：只有这些是提示文字的来源）。
    pub sections: Vec<PromptSection>,
    pub tools: ToolSet,
    /// 这一轮用的模型（含 effort）。
    pub model: ModelConfig,
    /// 有备用模型可换时，给人看的名字（`fallback`）。已经换到备用的（`komo.live.run.fallback`）
    /// 是 `None`：只换一次。
    pub fallback: Option<String>,
    pub budget: RunBudget,
    /// 提示缓存的路由键（通常是会话 id，fork 任务给派它的会话）。
    pub cache_key: Option<String>,
    pub max_output_tokens: Option<u32>,
}

/// [`AgentHooks::context_entries`] 看到的：这一轮请求前已提交的上下文。
pub struct ContextRequest<'a> {
    pub conversation: ConversationId,
    /// 这次生成所属 Run 的首个输入（`komo.live.run.inputs[0]`）；不在 Run 里是 `None`。
    pub run: Option<SubmissionId>,
    pub entries: &'a [EntryRecord],
    pub view: &'a ContextView,
    /// 这一轮的时刻（毫秒），追加的消息用它作时间戳。
    pub now: i64,
}

#[async_trait]
pub trait AgentHooks: Send + Sync {
    async fn prepare(
        &self,
        request: ContextRequest<'_>,
    ) -> Result<(AgentSetup, Vec<EntryDraft>, CompactionSetup), HookError> {
        let conversation = request.conversation;
        let setup = self.setup(conversation, &request.view.messages).await?;
        let entries = self.context_entries(request).await?;
        Ok((setup, entries, self.compaction(conversation).await?))
    }

    /// 冻结请求只按需取图片解析器，不能依赖当前模型目录。
    async fn request_images(
        &self,
        _conversation: ConversationId,
    ) -> Result<Option<Arc<dyn ImageResolver>>, HookError> {
        Ok(None)
    }

    /// 生成的 `prepare` 问：conversation 此刻的 agent 是什么样。`context` 是已提交上下文
    /// 推导出的消息（带 system 消息），渲染"只在变了才重写"的段时要看已经展示过什么。
    async fn setup(
        &self,
        conversation: ConversationId,
        context: &[Message],
    ) -> Result<AgentSetup, HookError>;

    /// 系统段之外、这一轮请求之前要追加的 entry（Run 的记忆召回块，以及
    /// 遗忘之后改写旧块的 write entry）。生成的 `prepare` 每轮问一次，交回的 entry 排在系统段补丁
    /// 之后、与它们同一次提交；带 `edits` 的会让缓存断点补在第一条被改的消息之前。默认什么都不加。
    async fn context_entries(
        &self,
        _request: ContextRequest<'_>,
    ) -> Result<Vec<EntryDraft>, HookError> {
        Ok(Vec::new())
    }

    /// 只要工具表（工具任务、图片解析）。默认从 [`Self::setup`] 里取；钩子可以覆盖成更便宜的。
    async fn tools(&self, conversation: ConversationId) -> Result<ToolSet, HookError> {
        Ok(self.setup(conversation, &[]).await?.tools)
    }

    /// 压缩要的：阈值与账的旋钮、摘要提示、摘要用的模型（`komo.compaction` 任务与生成的
    /// `prepare` / 溢出恢复问）。默认从 [`Self::setup`] 推：在线压缩关着、旋钮取 `[compaction]`
    /// 默认值、摘要用这一轮的模型与 pi 的结构化提示——衰减与溢出恢复照样工作。gateway 覆盖它，
    /// 接上配置与 komo-agent 的摘要提示（D5）。
    async fn compaction(&self, conversation: ConversationId) -> Result<CompactionSetup, HookError> {
        let setup = self.setup(conversation, &[]).await?;
        Ok(CompactionSetup {
            enabled: false,
            settings: Default::default(),
            model: setup.model,
            fallback: setup.fallback,
            prompt: SummaryPrompt::default(),
            retry: setup.budget.retry,
            cache_key: setup.cache_key,
        })
    }
}

/// 队列模式（spec §6 boundary 选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueMode {
    /// 每个 boundary 取该模式的第一项。
    #[default]
    OneAtATime,
    /// 取该模式的全部。
    All,
}

/// Harness 的设置；每个决定点现读（`Harness::set_settings` 热换）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSettings {
    pub steering_mode: QueueMode,
    pub follow_up_mode: QueueMode,
    /// 部分回复的节流提交间隔（§3.6 默认 250 ms）。
    pub partial_interval: Duration,
    /// 工具输出尾巴的节流提交间隔。
    pub output_interval: Duration,
    /// 槽位里保留的输出尾巴最多多少字节。
    pub tail_bytes: usize,
    /// `probe` 阶段两次探测的间隔（§5：每轮探一次，`sleep(until)` 后再探）。
    pub probe_interval: Duration,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        Self {
            steering_mode: QueueMode::OneAtATime,
            follow_up_mode: QueueMode::OneAtATime,
            partial_interval: Duration::from_millis(250),
            output_interval: Duration::from_millis(250),
            tail_bytes: 4096,
            probe_interval: Duration::from_secs(5),
        }
    }
}

/// 生成与工具任务共用的依赖：钩子、无状态的模型调用、子进程探测、设置。
pub struct HarnessDeps {
    pub hooks: Arc<dyn AgentHooks>,
    /// 按模型配置路由（生产是 [`RoutingStream`](komo_llm::RoutingStream)）。
    pub stream: Arc<dyn komo_llm::ModelStream>,
    /// 工具任务 `probe` 阶段探子进程用的（生产是带身份核对的 [`IdentityProbe`]，测试里换替身）。
    pub probe: Arc<dyn ProcessProbe>,
    /// codemode 的 worker 怎么起（`docs/codemode.md` §4）；`None` = 这台 Gateway 没有接 codemode，
    /// `codemode` 工具的任务以 Failed 收场。热换：Gateway 重装配时 [`Self::set_codemode`]。
    codemode: arc_swap::ArcSwapOption<komo_tools::codemode::Worker>,
    /// `task` 要 agent / gateway 侧才有的东西（`orchestration`）；默认什么都没装配。
    pub orchestration: Arc<dyn OrchestrationHooks>,
    settings: arc_swap::ArcSwap<HarnessSettings>,
}

impl HarnessDeps {
    pub fn new(hooks: Arc<dyn AgentHooks>, stream: Arc<dyn komo_llm::ModelStream>) -> Self {
        Self {
            hooks,
            stream,
            probe: Arc::new(IdentityProbe),
            codemode: arc_swap::ArcSwapOption::empty(),
            orchestration: Arc::new(NoOrchestration),
            settings: arc_swap::ArcSwap::from_pointee(HarnessSettings::default()),
        }
    }

    pub fn with_probe(mut self, probe: Arc<dyn ProcessProbe>) -> Self {
        self.probe = probe;
        self
    }

    pub fn with_codemode(self, worker: Option<komo_tools::codemode::Worker>) -> Self {
        self.set_codemode(worker);
        self
    }

    pub fn with_orchestration(mut self, orchestration: Arc<dyn OrchestrationHooks>) -> Self {
        self.orchestration = orchestration;
        self
    }

    /// 当前设置：每个决定点现读。
    pub fn settings(&self) -> Arc<HarnessSettings> {
        self.settings.load_full()
    }

    /// codemode 的 worker：每次脚本现读。
    pub fn codemode(&self) -> Option<komo_tools::codemode::Worker> {
        self.codemode.load_full().map(|worker| (*worker).clone())
    }

    pub fn set_codemode(&self, worker: Option<komo_tools::codemode::Worker>) {
        self.codemode.store(worker.map(Arc::new));
    }

    pub fn set_settings(&self, settings: HarnessSettings) {
        self.settings.store(Arc::new(settings));
    }
}

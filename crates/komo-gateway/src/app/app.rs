//! 应用层聚合根 [`App`]：持有全部业务资源，与 HTTP / SSE / Telegram / Web Push 解耦。
//!
//! 一次装配，所有入口共用。`GatewayState` 持有 `Arc<App>` 并补充接入层资源（本机令牌、
//! 遥测状态、Web Push、Telegram）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;
use komo_config::ConfigHolder;
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::{Clock, CronRepo, GatewayError, LlmClient, SuggestionRepo};
use komo_kernel::types::ids::{ExecutorId, RunId};
use komo_kernel::types::model::ModelConfig;
use komo_kernel::types::turn::{LlmError, TurnRequest};
use komo_llm::EffortCapabilities;
use komo_runtime::durable::harness::RetryPolicy;
use komo_store::{Db, TursoAutomationRepo, TursoBotDocRepo, TursoItemRepo, TursoSuggestionRepo};
use komo_tools::executor::ToolExecutor;

use crate::app::error::{OperationError, OperationResult};
use crate::app::events::{EventHub, SharedHub};
use crate::app::item::ItemManager;
use crate::app::notify::{Notifier, NotifyEvent};

/// 系统时钟。**进程里唯一读墙上时间的地方**（其余一切经 `Clock`）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// 可以在热重载时换掉的模型后端。
///
/// 「模型改完，下一个 Run 用新模型，**正在跑的 Run 继续用它开始时抓的快照**」
/// （§3 第 2 步）——`begin_turn` 时读一次当前实例，读到之后那个 driver 就属于那个
/// Run，中途不会被换走。
pub struct SwappableLlm {
    inner: arc_swap::ArcSwap<ArcLlm>,
}

struct ArcLlm(Arc<dyn LlmClient>);

impl std::fmt::Debug for SwappableLlm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwappableLlm").finish_non_exhaustive()
    }
}

impl SwappableLlm {
    pub fn new(client: Arc<dyn LlmClient>) -> Self {
        SwappableLlm {
            inner: arc_swap::ArcSwap::from_pointee(ArcLlm(client)),
        }
    }

    /// 换成新造的那一个。**只影响之后开始的 Run。**
    pub fn swap(&self, client: Arc<dyn LlmClient>) {
        self.inner.store(Arc::new(ArcLlm(client)));
    }
}

#[async_trait]
impl LlmClient for SwappableLlm {
    async fn begin_turn(
        &self,
        req: TurnRequest,
    ) -> Result<Box<dyn komo_kernel::traits::TurnDriver>, LlmError> {
        let current = self.inner.load();
        current.0.begin_turn(req).await
    }
}

/// 没有配置模型 / 配置不可用时的后端：每次调用都报同一个明确的错误。
///
/// 它存在只是为了让应用**起得来**——介入、恢复扫描与操作命令都不依赖模型，
/// 而一个连 `komo doctor` 都跑不起来的进程什么都诊断不了。
#[derive(Debug)]
pub struct UnconfiguredLlm {
    reason: String,
}

impl UnconfiguredLlm {
    pub fn new(reason: impl Into<String>) -> Self {
        UnconfiguredLlm {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl LlmClient for UnconfiguredLlm {
    async fn begin_turn(
        &self,
        _req: TurnRequest,
    ) -> Result<Box<dyn komo_kernel::traits::TurnDriver>, LlmError> {
        Err(LlmError::Rejected {
            status: 503,
            message: format!("模型后端不可用：{}", self.reason),
        })
    }
}

/// 一次装配出来的应用层业务状态（不含任何 HTTP / SSE 编码 / Telegram / Push 字段）。
pub struct App {
    pub home: PathBuf,
    /// 共享 agent 目录按哪个家目录算（§5.6）。见 [`AppAssembly::shared_home`]。
    pub shared_home: Option<PathBuf>,
    pub instance_id: String,
    pub started_at: Timestamp,
    pub executor: ExecutorId,
    pub clock: Arc<dyn Clock>,
    pub config: Arc<ConfigHolder>,
    pub caps: EffortCapabilities,
    /// `aux.db`（toasty 模型，只装 cron / memory / 幂等键这类辅助表，
    /// `docs/storage-durable-d5.md` §1）。
    pub db: Db,
    /// 新存储与 harness（`durable.db`）。
    pub durable: Arc<crate::app::runtime::DurableCore>,
    /// 纯内存广播（每个 Session 一路 + 全局事件环）。
    pub hub: SharedHub,
    pub cron: Arc<dyn CronRepo>,
    pub suggestions: Arc<dyn SuggestionRepo>,
    /// bot 的文档（`SOUL.md`、`MEMORY.md`…，`docs/memory-redesign.md` §4）：库为准，缓存同步读。
    pub bot_docs: Arc<crate::app::bot::bot_files::BotDocs>,
    /// Hindsight 后端与 retain 泵（`docs/lean.md` §5）。
    pub memory_service: Arc<crate::app::memory::MemoryService>,
    /// 目标与领域（现在的 Item）：`/v1/matters`。
    pub items: Arc<ItemManager>,
    pub llm: Arc<SwappableLlm>,
    /// provider 报的上下文窗口（配置没写 `context_window` 的模型）。
    pub windows: crate::app::runtime::windows::WindowCache,
    /// 注入了模型后端（测试）就不探：探测要走真网络。
    probe_windows: bool,
    /// 首轮跑完后用记忆模型起会话标题。注入模型后端的测试里关着。
    pub auto_title: bool,
    /// MCP 服务器的连接（`docs/mcp.md` §2.2）：受理 Run 前问它一次，登录后才连上的服务器的
    /// 工具从这里挂进执行器。
    pub mcp: Arc<komo_tools::mcp::McpHub>,
    /// 工具目录本身：MCP 工具的挂上 / 撤下与工具名清单都经它。
    pub tool_executor: Arc<ToolExecutor>,
    /// §5.6 那份**活的** skill 注册表。
    ///
    /// 存的是注册表而不是渲染好的那一段文本：文本按用途现渲染（系统提示一处、`skill://`
    /// 的挂载点一处），**事实只有这一份**。注册表每次查询重扫目录（§5.6），所以"人改了
    /// SKILL.md"不必重启。
    pub skills: Arc<std::sync::RwLock<komo_agent::skills::SkillRegistry>>,
    /// 正在被人看着的 Run。
    ///
    /// **一个 Run 只有一个看的人**：Cron 的看客与交互的看客都登记在这里。
    pub watching: Mutex<std::collections::BTreeSet<RunId>>,
    /// 模型请求的有界退避预算上限（§8.5）。
    pub max_retries: u32,
    /// 一段最多跑几轮模型（§6）；`None` = 不设。
    pub max_rounds: Option<u32>,
    /// 每轮改了哪些文件：只活在进程里，不是事实来源。
    pub changes: crate::app::runtime::changes::ChangeRecorder,
    /// 纯业务通知出口（不含 URL、按钮、HTTP、Telegram、Push）。
    pub notifier: Arc<dyn Notifier>,
    /// 测试用：注入了脚本模型替身时打开（跳过工具过滤的额外约束）。
    #[cfg(any(test, feature = "test-support"))]
    scripted_tools: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("instance_id", &self.instance_id)
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

/// 装配 [`App`] 要的外部依赖。
pub struct AppAssembly {
    pub home: PathBuf,
    pub config: Arc<ConfigHolder>,
    pub caps: EffortCapabilities,
    pub db: Db,
    /// 新存储的核心。
    pub durable: Arc<crate::app::runtime::DurableCore>,
    pub clock: Arc<dyn Clock>,
    pub instance_id: String,
    /// 测试注入的模型后端；`None` = 按配置造。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// 测试注入的记忆后端；`None` = 按 `[memory.hindsight]` 造（没配就没有）。
    pub memory_backend: Option<Arc<dyn crate::app::memory::Backend>>,
    /// 共享 agent 目录（`~/.agents/skills`）按哪个家目录算；`None` = 当前用户的家目录。
    pub shared_home: Option<PathBuf>,
    pub tools: Vec<Arc<dyn komo_kernel::traits::Tool>>,
    /// codemode 的 worker（`docs/codemode.md`）；`None` = 没装配，`codemode` 也不在 `tools` 里。
    pub codemode: Option<komo_tools::codemode::Worker>,
    /// MCP 连接，后台连着；`tools` 里没有 MCP 工具，受理 Run 时才挂进来。
    pub mcp: Arc<komo_tools::mcp::McpHub>,
    /// 纯业务通知出口。
    pub notifier: Arc<dyn Notifier>,
}

impl App {
    /// 把 store 与 runtime 接成一个应用实例。
    pub async fn assemble(parts: AppAssembly) -> Result<Arc<App>, GatewayError> {
        let AppAssembly {
            home,
            config,
            caps,
            db,
            durable,
            clock,
            instance_id,
            llm,
            memory_backend: injected_backend,
            shared_home,
            tools,
            codemode,
            mcp,
            notifier,
        } = parts;

        let snapshot = config.current();
        let executor = ExecutorId::from_raw(instance_id.clone());
        let hub: SharedHub = Arc::new(EventHub::new());

        // 目标行上留着的定时搬进 `automations` 表（可重入）。必须先于调度器起：之后调度器只读那张表。
        match komo_store::migrate_schedules_into_automations(&db).await {
            Ok(0) => {}
            Ok(moved) => tracing::info!(moved, "目标上的定时已搬进 automations 表"),
            Err(error) => {
                tracing::error!(%error, "定时搬进 automations 表失败，Gateway 不起");
                return Err(GatewayError::from(error));
            }
        }
        // 加短号之前建的事项按创建先后编号（可重入）。编不上不挡启动：网页上只是不显示号。
        match komo_store::backfill_numbers(&db).await {
            Ok(0) => {}
            Ok(numbered) => tracing::info!(numbered, "存量事项已编短号"),
            Err(error) => tracing::warn!(%error, "存量事项编短号失败"),
        }
        let cron: Arc<dyn CronRepo> = Arc::new(TursoAutomationRepo::new(db.clone()));
        let suggestions: Arc<dyn SuggestionRepo> = Arc::new(TursoSuggestionRepo::new(db.clone()));
        let bot_docs = Arc::new(
            crate::app::bot::bot_files::BotDocs::load(Arc::new(TursoBotDocRepo::new(db.clone())))
                .await
                .map_err(GatewayError::from)?,
        );
        // 还没进库的 bot：旧的 `SOUL.md` / `MEMORY.md` / 主题 / archive 导成第一版（可重入，进过库的跳过）。
        let today = clock
            .now()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .date();
        for profile in snapshot.agent.agents.values() {
            let dir = crate::app::bot::bot_files::bot_dir_of(&snapshot, &profile.id);
            match bot_docs
                .import_legacy(&profile.id, &dir, today, clock.now())
                .await
            {
                Ok(0) => {}
                Ok(count) => tracing::info!(bot = %profile.id, count, "bot 的旧文件已导进库"),
                Err(error) => {
                    tracing::error!(bot = %profile.id, %error, "bot 的旧文件没能导进库，Gateway 不起");
                    return Err(GatewayError::Internal(error.to_string()));
                }
            }
        }

        // 事件与工作队列走新存储（W3c）。
        let (events, work) = crate::app::memory::tick::seams(&durable, &config, &clock);
        // 事项的承诺类操作读同一份事件找用户原话；retain 泵也读它。
        let item_repo: Arc<dyn komo_kernel::traits::ItemRepo> =
            Arc::new(TursoItemRepo::new(db.clone()));
        let items = Arc::new(ItemManager::new(
            Arc::clone(&item_repo),
            Arc::clone(&events),
            Arc::clone(&clock),
        ));
        let backend: Option<Arc<dyn crate::app::memory::Backend>> =
            injected_backend.or_else(|| {
                snapshot.start_only.hindsight.as_ref().map(|hindsight| {
                    tracing::info!(url = %hindsight.url, bank = %hindsight.bank, "记忆接了 Hindsight");
                    Arc::new(crate::app::memory::hindsight::Hindsight::new(hindsight))
                        as Arc<dyn crate::app::memory::Backend>
                })
            });
        let memory_service = Arc::new(crate::app::memory::MemoryService::new(
            backend,
            crate::app::memory::Retainer::new(
                Arc::clone(&work),
                Arc::clone(&events),
                Arc::clone(&clock),
                Arc::clone(&config),
            ),
        ));
        // 注入了模型后端（测试）就不起标题：多出来的那次请求会吃掉脚本里下一段的答复。
        // 测的就是起标题的测试按数据目录单独打开（`enable_auto_title`）。
        #[cfg(any(test, feature = "test-support"))]
        let titles_under_test = auto_title_enabled(&home);
        #[cfg(not(any(test, feature = "test-support")))]
        let titles_under_test = false;
        let auto_title = llm.is_none() || titles_under_test;
        let probe_windows = llm.is_none();
        let llm = Arc::new(SwappableLlm::new(match llm {
            Some(client) => client,
            None => build_llm(&snapshot, &config, &caps),
        }));

        // §5.6 的目录行：注册表**启动时按快照造一份**，那一块文本按用途现渲染（系统提示
        // 一处、`skill://` 的挂载点一处）——两处同源，不会有"提示里有、读不到"这种事。
        let skills = Arc::new(std::sync::RwLock::new(skills_registry(
            &snapshot,
            shared_home.as_deref(),
        )));
        let executor_tools = Arc::new(
            ToolExecutor::new(tools)
                .with_codemode(codemode)
                .with_mcp(Arc::clone(&mcp)),
        );

        // 总轮数默认不设上限；停一条 Run 靠取消，单个 cron Job 想要上限就用自己的 `maxRounds`。
        let max_rounds = None;
        let max_retries = RetryPolicy::default().max_attempts;

        let changes =
            crate::app::runtime::changes::ChangeRecorder::new(home.join("runtime").join("changes"));
        Ok(Arc::new(App {
            home,
            shared_home,
            instance_id,
            started_at: clock.now(),
            executor,
            clock,
            config,
            caps,
            db,
            durable,
            hub,
            cron,
            suggestions,
            bot_docs,
            memory_service,
            items,
            llm,
            windows: crate::app::runtime::windows::WindowCache::default(),
            probe_windows,
            auto_title,
            watching: Mutex::new(std::collections::BTreeSet::new()),
            mcp,
            tool_executor: executor_tools,
            skills,
            max_retries,
            max_rounds,
            changes,
            notifier,
            #[cfg(any(test, feature = "test-support"))]
            scripted_tools: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    /// 一个 bot 的文档（读缓存、写库、写投影到它的 `{bot_dir}`）。
    pub fn bot_files(&self, bot: &str) -> crate::app::bot::bot_files::BotFiles {
        crate::app::bot::bot_files::BotFiles::new(
            Arc::clone(&self.bot_docs),
            bot,
            crate::app::bot::bot_files::bot_dir_of(&self.snapshot(), bot),
        )
    }

    /// 共享记忆（「关于用户」，所有 bot 共用，`docs/memory-redesign.md` §3）。
    pub fn shared_files(&self) -> crate::app::bot::bot_files::BotFiles {
        crate::app::bot::bot_files::BotFiles::shared(
            Arc::clone(&self.bot_docs),
            crate::app::bot::bot_files::shared_dir(&self.snapshot().start_only.data_dir),
        )
    }

    /// 发出一条纯业务通知（立即返回，渠道渲染与后台投递由注入的 [`Notifier`] 负责）。
    pub fn notify(&self, event: NotifyEvent) {
        self.notifier.notify(event);
    }

    /// 新存储的核心（`durable.db` 上的 harness）。保留 `Result` 是为了不改全部调用点的 `?`。
    pub fn core(&self) -> Result<&Arc<crate::app::runtime::DurableCore>, GatewayError> {
        Ok(&self.durable)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn enable_scripted_tools(&self) {
        self.scripted_tools
            .store(true, std::sync::atomic::Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn scripted_tools(&self) -> bool {
        self.scripted_tools
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// 把外部提交的 completion alias 解析成一份完整配置。Session 与 Cron 共用这一条路。
    pub(crate) fn completion_model(&self, alias: &str) -> OperationResult<ModelConfig> {
        let snapshot = self.snapshot();
        snapshot
            .model_catalog
            .completion(alias.trim())
            .cloned()
            .ok_or_else(|| {
                let configured = snapshot
                    .model_catalog
                    .completions()
                    .map(|(alias, _)| alias)
                    .collect::<Vec<_>>()
                    .join(", ");
                OperationError::invalid(format!(
                    "未知 completion 模型 alias `{}`；可选值：{}",
                    alias.trim(),
                    configured
                ))
            })
    }

    pub fn snapshot(&self) -> Arc<ConfigSnapshot> {
        self.config.current()
    }

    /// 执行器此刻挂着的工具名。提示里的 skills 目录行按它门控（§5.6 的 `requires_tools:`）。
    pub fn tool_names(&self) -> Vec<String> {
        self.tool_executor.tool_names()
    }

    /// 等登录的 MCP 服务器凭证变了就连上，把它的工具挂进执行器（`docs/mcp.md` §2.2）。
    pub async fn refresh_mcp(&self) {
        self.mcp.wait_for_startup().await;
        let added = self.tool_executor.install(self.mcp.refresh().await);
        if !added.is_empty() {
            tracing::info!(
                tools = added.len(),
                "MCP 服务器连上了，工具从这条 Run 起可用"
            );
            self.refresh_skills_prompt();
        }
    }

    /// 热重载换了 `[mcp.servers]`（`docs/mcp.md` §2.2）。
    pub fn reconcile_mcp(&self) -> Vec<komo_kernel::protocol::http::McpServerStatus> {
        let snapshot = self.snapshot();
        let change = self.mcp.reconcile(&snapshot.mcp, &self.config.secrets());
        let withdrawn = self.tool_executor.withdraw(change.withdrawn);
        let added = self.tool_executor.install(self.mcp.new_tools());
        tracing::info!(
            added = %change.added.join("、"),
            removed = %change.removed.join("、"),
            withdrawn = withdrawn.len(),
            installed = added.len(),
            "MCP 服务器按新配置增删了"
        );
        self.mcp.statuses()
    }

    /// 手动断开点名的 MCP 服务器（空 = 全部）；工具还挂着，调用报"已手动断开"。
    pub async fn disconnect_mcp(
        &self,
        servers: &[String],
    ) -> Result<Vec<komo_kernel::protocol::http::McpServerStatus>, String> {
        self.mcp.disconnect(servers).await
    }

    /// `komo mcp reconnect`（`docs/mcp.md` §2.5）：点名的服务器（空 = 全部）断开重连。
    pub async fn reconnect_mcp(
        &self,
        servers: &[String],
    ) -> Result<Vec<komo_kernel::protocol::http::McpServerStatus>, String> {
        let statuses = self.mcp.reconnect(servers).await?;
        let added = self.tool_executor.install(self.mcp.new_tools());
        if !added.is_empty() {
            tracing::info!(
                tools = added.len(),
                "MCP 服务器重连后挂上了新工具，从下一条 Run 起可用"
            );
            self.refresh_skills_prompt();
        }
        Ok(statuses)
    }

    /// 按**当前**快照重装 skill 注册表（§5.6）。
    pub fn refresh_skills_prompt(&self) {
        let snapshot = self.snapshot();
        let tool_names = self.tool_names();
        let fresh = skills_registry(&snapshot, self.shared_home.as_deref());
        let mut current = self.skills.write().expect("skills 注册表");
        let before = skills_block(&current, &tool_names);
        let after = skills_block(&fresh, &tool_names);
        *current = fresh;
        if before == after {
            return;
        }
        tracing::info!(
            skills = after
                .as_deref()
                .map_or(0, |block| block.lines().count().saturating_sub(2)),
            "系统提示里的 skills 目录行变了"
        );
    }

    /// 按**当前**快照造一个 Cron 调度器。
    pub fn cron_scheduler(self: &Arc<Self>) -> komo_runtime::scheduler::CronScheduler {
        let target = self.durable_cron_target();
        komo_runtime::scheduler::CronScheduler::new(
            Arc::clone(&self.cron),
            target,
            Arc::clone(&self.clock),
            Arc::new(komo_runtime::scheduler::JiffZoneResolver::new()),
            self.snapshot().model.clone(),
        )
    }

    /// 这一轮扫描投出去的每一次触发都找个人盯着。
    pub async fn watch_fired(self: &Arc<Self>, fired: &[komo_runtime::scheduler::Fired]) {
        for one in fired {
            let job = self.cron.get(&one.job).await.ok().flatten();
            match job {
                Some(job) => self.watch_cron_run(one, &job, true),
                None => tracing::debug!(job = %one.job, "触发之后这个 Job 不在了，不盯了"),
            }
        }
    }

    /// 开始盯这个 Run。答 `false` = 已经有人在看了，别再起一个。
    pub fn start_watching(&self, run: &RunId) -> bool {
        self.watching.lock().expect("看客表").insert(run.clone())
    }

    pub fn stop_watching(&self, run: &RunId) {
        self.watching.lock().expect("看客表").remove(run);
    }

    /// 盯一次触发。`scheduled = false` 是手动 run：它没有触发记录，不回写状态。
    pub fn watch_cron_run(
        self: &Arc<Self>,
        fired: &komo_runtime::scheduler::Fired,
        job: &komo_kernel::cron::CronJob,
        scheduled: bool,
    ) {
        let watched = crate::app::automation::watch::Watched::of(fired, job, scheduled);
        crate::app::automation::cron_watch::watch(Arc::clone(self), watched);
    }

    /// 模型 / 凭证变了：换掉实例。**正在跑的 Run 不换**——它握着自己那一个 driver。
    pub fn rebuild_llm(&self) {
        let snapshot = self.snapshot();
        self.llm
            .swap(build_llm(&snapshot, &self.config, &self.caps));
        tracing::info!("模型后端已按新配置重建（正在跑的 Run 不受影响）");
    }

    /// 给配置里没写 `context_window` 的 completion 模型各起一次后台探测。
    pub fn spawn_window_probes(self: &Arc<Self>) {
        if !self.probe_windows {
            return;
        }
        let snapshot = self.snapshot();
        for (alias, model) in snapshot.model_catalog.completions() {
            let Some(config) = model.completion() else {
                continue;
            };
            if config.context_window.is_some() {
                continue;
            }
            let key = crate::app::runtime::windows::key_of(config);
            if !self.windows.begin(&key) {
                continue;
            }
            let app = Arc::clone(self);
            let config = config.clone();
            let alias = alias.to_string();
            let factory = llm_factory(&snapshot, &self.config, &self.caps);
            tokio::spawn(async move {
                let result = komo_llm::probe_context_window(&factory, &config).await;
                let outcome = match result {
                    Ok(Some(window)) => crate::app::runtime::windows::WindowState::Found(window),
                    Ok(None) => crate::app::runtime::windows::WindowState::Missing,
                    Err(error) => {
                        tracing::warn!(alias, %error, "探测模型上下文窗口失败；可在 model.<alias>.context_window 里写明");
                        crate::app::runtime::windows::WindowState::Failed(error.to_string())
                    }
                };
                app.windows.finish(key, outcome);
            });
        }
    }

    /// 对 `aux.db` 做一次启动期的写（见 [`komo_store::Db::first_write`]）。
    pub async fn warm_aux_db(&self) -> Result<(), GatewayError> {
        Ok(self.db.first_write().await?)
    }
}

/// Durable 模式下 cron / 投递 / memory 等辅助表的库文件名（在数据目录里，与 `durable.db` 并列）。
pub const AUX_DB_FILE: &str = "aux.db";

/// §8.10 第 4 条要拦的那些路径：**komo 自己的状态**。
pub fn protected_paths(snapshot: &ConfigSnapshot, home: &std::path::Path) -> Vec<PathBuf> {
    vec![
        snapshot.paths.sessions_dir.clone(),
        snapshot.start_only.db_path.clone(),
        home.join(komo_store::durable::DURABLE_DB_FILE),
        home.join(AUX_DB_FILE),
        snapshot.paths.runtime_dir.clone(),
        home.join(".env"),
    ]
}

/// 模型后端与窗口探测共用的工厂：凭证、effort 能力表、ChatGPT 凭证路径只在这一处接。
fn llm_factory(
    snapshot: &ConfigSnapshot,
    config: &ConfigHolder,
    caps: &EffortCapabilities,
) -> komo_llm::LlmFactory {
    komo_llm::LlmFactory::new(config.secrets(), caps.clone()).with_chatgpt_credentials_path(
        komo_llm::codex_auth::credentials_path(&snapshot.start_only.data_dir),
    )
}

/// 按当前快照造一份 skill 注册表（§5.6）。
fn skills_registry(
    snapshot: &ConfigSnapshot,
    shared_home: Option<&std::path::Path>,
) -> komo_agent::skills::SkillRegistry {
    let home = match shared_home {
        Some(home) => Some(home.to_path_buf()),
        None => komo_config::user_home().ok(),
    };
    komo_agent::skills::SkillRegistry::from_snapshot(snapshot, home.as_deref())
}

/// 系统提示里那一块目录行（§5.6）。
pub(crate) fn skills_block(
    registry: &komo_agent::skills::SkillRegistry,
    tool_names: &[String],
) -> Option<String> {
    registry.prompt_block(&komo_agent::skills::OfferContext::here(
        tool_names.iter().cloned(),
    ))
}

/// 按快照造模型后端；造不出来就退到 [`UnconfiguredLlm`]，**不让应用起不来**。
fn build_llm(
    snapshot: &ConfigSnapshot,
    config: &ConfigHolder,
    caps: &EffortCapabilities,
) -> Arc<dyn LlmClient> {
    let factory = llm_factory(snapshot, config, caps);
    match komo_llm::RoutingLlm::from_snapshot(snapshot, factory) {
        Ok(routing) => Arc::new(routing),
        Err(error) => {
            tracing::warn!(%error, "模型后端造不出来：Gateway 照常启动，模型调用会报这个错");
            Arc::new(UnconfiguredLlm::new(error.to_string()))
        }
    }
}

/// Durable 模式的无状态模型后端（`ModelStream`），按配置路由。
pub(crate) fn build_stream(
    snapshot: &ConfigSnapshot,
    config: &ConfigHolder,
    caps: &EffortCapabilities,
) -> Arc<dyn komo_llm::ModelStream> {
    let factory = llm_factory(snapshot, config, caps);
    match komo_llm::RoutingStream::from_snapshot(snapshot, factory) {
        Ok(routing) => Arc::new(routing),
        Err(error) => {
            tracing::warn!(%error, "模型后端造不出来：Gateway 照常启动，模型调用会报这个错");
            Arc::new(komo_llm::RoutingStream::lazy(llm_factory(
                snapshot, config, caps,
            )))
        }
    }
}

/// 注入了模型替身的 Gateway 默认不起会话标题（多出来的那次请求会吃掉脚本里下一段）；
/// 测起标题本身的测试按数据目录打开它。装配时查一次，**没开过就是 false**，生产路径不受影响。
#[cfg(any(test, feature = "test-support"))]
fn auto_title_homes() -> &'static std::sync::Mutex<Vec<std::path::PathBuf>> {
    static HOMES: std::sync::OnceLock<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::OnceLock::new();
    HOMES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 下一次在 `home` 起 App/Gateway 时打开 / 关闭自动起标题。
#[cfg(any(test, feature = "test-support"))]
pub fn enable_auto_title(home: &std::path::Path, on: bool) {
    let mut homes = auto_title_homes().lock().expect("起标题开关表");
    homes.retain(|path| path != home);
    if on {
        homes.push(home.to_path_buf());
    }
}

#[cfg(any(test, feature = "test-support"))]
fn auto_title_enabled(home: &std::path::Path) -> bool {
    auto_title_homes()
        .lock()
        .expect("起标题开关表")
        .iter()
        .any(|path| path == home)
}

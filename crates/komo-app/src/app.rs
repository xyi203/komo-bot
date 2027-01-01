//! 应用层聚合根 [`App`]：持有全部业务资源，与 HTTP / SSE / Telegram / Web Push 解耦。
//!
//! 一次装配，所有入口共用。`GatewayState` 持有 `Arc<App>` 并补充接入层资源（本机令牌、
//! 遥测状态、Web Push、Telegram）。

use std::path::PathBuf;
use std::sync::Arc;

use crate::config::ConfigHolder;
use jiff::Timestamp;
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::{Clock, CronRepo, GatewayError, LlmClient, SuggestionRepo};
use komo_kernel::types::ids::ExecutorId;
use komo_llm::EffortCapabilities;
use komo_runtime::durable::harness::RetryPolicy;
use komo_store::{Db, TursoAutomationRepo, TursoBotDocRepo, TursoItemRepo, TursoSuggestionRepo};
use komo_tools::executor::ToolExecutor;

use crate::activity::Activity;
use crate::automation::Automations;
use crate::base::Base;
use crate::bot::Bots;
use crate::card::Cards;
use crate::chat::Chats;
use crate::events::{EventHub, SharedHub};
use crate::item::Items;
use crate::item_manager::ItemManager;
use crate::library::Library;
use crate::llm::{SwappableLlm, UnconfiguredLlm};
use crate::memory::Memories;
use crate::notify::Notifier;
use crate::worker::{Jobs, Workers};

/// 系统时钟。**进程里唯一读墙上时间的地方**（其余一切经 `Clock`）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// 一次装配出来的应用层业务状态（不含任何 HTTP / SSE 编码 / Telegram / Push 字段）。
///
/// 只剩装配：[`Base`]（`Deref` 目标，所以 `app.clock`、`app.snapshot()`、`app.items` 照旧能用）、
/// 各业务子系统（经同名取法拿 `&Arc<_>`）和只有装配层才碰的几样（MCP、改动记录、实例标识）。
pub struct App {
    /// 共用资源；gateway 里要 `&Arc<Base>`（如 `agent_env::resolve`）的地方直接取它。
    pub base: Arc<Base>,
    chats: Arc<Chats>,
    workers: Arc<Workers>,
    jobs: Arc<Jobs>,
    automations: Arc<Automations>,
    memories: Arc<Memories>,
    item_ops: Arc<Items>,
    cards: Arc<Cards>,
    library: Arc<Library>,
    bots: Arc<Bots>,
    activity: Arc<Activity>,
    /// 共享 agent 目录按哪个家目录算（§5.6）。见 [`AppAssembly::shared_home`]。
    pub shared_home: Option<PathBuf>,
    pub instance_id: String,
    pub started_at: Timestamp,
    pub executor: ExecutorId,
    /// 注入了模型后端（测试）就不探：探测要走真网络。
    probe_windows: bool,
    /// MCP 服务器的连接（`docs/mcp.md` §2.2）：受理 Run 前问它一次，登录后才连上的服务器的
    /// 工具从这里挂进执行器。
    pub mcp: Arc<komo_tools::mcp::McpHub>,
    /// 每轮改了哪些文件：只活在进程里，不是事实来源。
    pub changes: crate::runtime::changes::ChangeRecorder,
    /// 外部 agent 驱动对话时，它这一轮里能用的 Komo 工具（`docs/acp.md` §6）。
    pub desk: crate::runtime::driver::desk::Desk,
    /// 测试用：注入了脚本模型替身时打开（跳过工具过滤的额外约束）。
    #[cfg(any(test, feature = "test-support"))]
    scripted_tools: std::sync::atomic::AtomicBool,
}

impl std::ops::Deref for App {
    type Target = Base;

    fn deref(&self) -> &Base {
        &self.base
    }
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("instance_id", &self.instance_id)
            .field("home", &self.base.home)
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
    pub durable: Arc<crate::durable::DurableCore>,
    pub clock: Arc<dyn Clock>,
    pub instance_id: String,
    /// 测试注入的模型后端；`None` = 按配置造。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// 测试注入的记忆后端；`None` = 按 `[memory.hindsight]` 造（没配就没有）。
    pub memory_backend: Option<Arc<dyn crate::memory::Backend>>,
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

        // 提交订阅（faulted 索引、读缓存）与关闭前收尾要在引擎调度开始之前接上：`DurableCore::open`
        // 之后调度是暂停的，`resume` 在 `assemble` 返回之后才调，所以这里一定赶得上。
        let chat_state = crate::chat::ChatState::new(&durable);
        let usage = crate::activity::usage_report::new_usage_cache(&durable);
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
            crate::bot_files::BotDocs::load(Arc::new(TursoBotDocRepo::new(db.clone())))
                .await
                .map_err(GatewayError::from)?,
        );
        // 还没进库的 bot：旧的 `SOUL.md` / `MEMORY.md` / 主题 / archive 导成第一版（可重入，进过库的跳过）。
        let today = clock
            .now()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .date();
        for profile in snapshot.agent.agents.values() {
            let dir = crate::bot_files::bot_dir_of(&snapshot, &profile.id);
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
        let (events, work) = crate::memory::tick::seams(&durable, &config, &clock);
        // 事项的承诺类操作读同一份事件找用户原话；retain 泵也读它。
        let item_repo: Arc<dyn komo_kernel::traits::ItemRepo> =
            Arc::new(TursoItemRepo::new(db.clone()));
        let items = Arc::new(ItemManager::new(
            Arc::clone(&item_repo),
            Arc::clone(&events),
            Arc::clone(&clock),
        ));
        let backend: Option<Arc<dyn crate::memory::Backend>> = injected_backend.or_else(|| {
            snapshot.start_only.hindsight.as_ref().map(|hindsight| {
                tracing::info!(url = %hindsight.url, bank = %hindsight.bank, "记忆接了 Hindsight");
                Arc::new(crate::memory::hindsight::Hindsight::new(hindsight))
                    as Arc<dyn crate::memory::Backend>
            })
        });
        let memory_service = Arc::new(crate::memory::MemoryService::new(
            backend,
            crate::memory::Retainer::new(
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

        let changes = crate::runtime::changes::ChangeRecorder::new(
            home.join("runtime").join("changes"),
            config.jails(),
        );
        // 收走密钥动了文件，重载一次，免得配置检查报「文件改了但没装上」。
        if config.try_import_env()
            && let Err(error) = config.reload()
        {
            tracing::warn!(%error, "收走 .env 之后没能重载配置");
        }
        let vault = Arc::new(crate::vault::Vault::open(
            &home,
            crate::config::key_dir(&home),
        ));
        vault.mask_service(&config.secrets());
        let started_at = clock.now();
        // `reloader` 要弱引用回 `App` 自己：`new_cyclic` 的闭包里只存 `Weak`，不升级，所以不会 panic。
        // 闭包里只做同步的构造（不能 `?` / `.await`）：`Base` 先于各子系统，子系统由低层到高层。
        Ok(Arc::new_cyclic(|this| {
            let base = Arc::new(Base {
                home,
                clock,
                config,
                caps,
                db,
                durable,
                hub,
                cron,
                suggestions,
                bot_docs,
                items,
                llm,
                vault,
                notifier,
                reloader: Arc::new(crate::reload::AppReloader::new(this.clone())),
                max_retries,
                max_rounds,
            });
            let chats = Arc::new(Chats::new(
                Arc::clone(&base),
                chat_state,
                skills,
                executor_tools,
                auto_title,
            ));
            let workers = Arc::new(Workers::new(Arc::clone(&base), Arc::clone(&chats)));
            let jobs = Arc::new(Jobs::new(Arc::clone(&base)));
            let automations = Arc::new(Automations::new(Arc::clone(&base), Arc::clone(&chats)));
            let memories = Arc::new(Memories::new(
                Arc::clone(&base),
                Arc::clone(&automations),
                memory_service,
            ));
            let item_ops = Arc::new(Items::new(
                Arc::clone(&base),
                Arc::clone(&chats),
                Arc::clone(&automations),
            ));
            let cards = Arc::new(Cards::new(Arc::clone(&base), Arc::clone(&mcp)));
            let library = Arc::new(Library::new(Arc::clone(&base)));
            let bots = Arc::new(Bots::new(
                Arc::clone(&base),
                Arc::clone(&chats),
                Arc::clone(&automations),
                Arc::clone(&memories),
                Arc::clone(&cards),
            ));
            let activity = Arc::new(Activity::new(
                Arc::clone(&base),
                Arc::clone(&chats),
                Arc::clone(&item_ops),
                usage,
            ));
            App {
                base,
                chats,
                workers,
                jobs,
                automations,
                memories,
                item_ops,
                cards,
                library,
                bots,
                activity,
                shared_home,
                instance_id,
                started_at,
                executor,
                probe_windows,
                mcp,
                changes,
                desk: Default::default(),
                #[cfg(any(test, feature = "test-support"))]
                scripted_tools: std::sync::atomic::AtomicBool::new(false),
            }
        }))
    }

    /// 对话子系统（`docs/crate.md` §4.2）。
    pub fn chats(&self) -> &Arc<Chats> {
        &self.chats
    }

    /// Worker 子系统。
    pub fn workers(&self) -> &Arc<Workers> {
        &self.workers
    }

    /// 后台作业子系统。
    pub fn jobs(&self) -> &Arc<Jobs> {
        &self.jobs
    }

    /// Automation 子系统。
    pub fn automations(&self) -> &Arc<Automations> {
        &self.automations
    }

    /// 记忆子系统。
    pub fn memories(&self) -> &Arc<Memories> {
        &self.memories
    }

    /// 事项子系统。
    pub fn item_ops(&self) -> &Arc<Items> {
        &self.item_ops
    }

    /// 等用户点的卡片。
    pub fn cards(&self) -> &Arc<Cards> {
        &self.cards
    }

    /// 资料库。
    pub fn library(&self) -> &Arc<Library> {
        &self.library
    }

    /// Bot 子系统。
    pub fn bots(&self) -> &Arc<Bots> {
        &self.bots
    }

    /// 动态与用量只读聚合视图。
    pub fn activity(&self) -> &Arc<Activity> {
        &self.activity
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn enable_scripted_tools(&self) {
        self.scripted_tools
            .store(true, std::sync::atomic::Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn scripted_tools(&self) -> bool {
        self.scripted_tools
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// 执行器此刻挂着的工具名。提示里的 skills 目录行按它门控（§5.6 的 `requires_tools:`）。
    pub fn tool_names(&self) -> Vec<String> {
        self.chats.tool_executor.tool_names()
    }

    /// 等登录的 MCP 服务器凭证变了就连上，把它的工具挂进执行器（`docs/mcp.md` §2.2）。
    pub async fn refresh_mcp(&self) {
        self.mcp.wait_for_startup().await;
        let added = self.chats.tool_executor.install(self.mcp.refresh().await);
        if !added.is_empty() {
            tracing::info!(
                tools = added.len(),
                "MCP 服务器连上了，工具从这条 Run 起可用"
            );
            self.refresh_skills_prompt();
        }
        self.settle_connect_cards().await;
    }

    /// 连上了的应用：收起在等它的「连接」卡片。
    async fn settle_connect_cards(&self) {
        for status in self.mcp.statuses() {
            if status.state == komo_kernel::protocol::http::McpServerState::Connected
                && let Err(error) = self.cards.connected(&status.name).await
            {
                tracing::warn!(server = %status.name, error = %error.0.message, "连接卡片没能收起");
            }
        }
    }

    /// 热重载换了 `[mcp.servers]`（`docs/mcp.md` §2.2）。
    pub fn reconcile_mcp(&self) -> Vec<komo_kernel::protocol::http::McpServerStatus> {
        let snapshot = self.snapshot();
        let change = self.mcp.reconcile(&snapshot.mcp, &self.config.secrets());
        let withdrawn = self.chats.tool_executor.withdraw(change.withdrawn);
        let added = self.chats.tool_executor.install(self.mcp.new_tools());
        tracing::info!(
            added = %change.added.join("、"),
            removed = %change.removed.join("、"),
            withdrawn = withdrawn.len(),
            installed = added.len(),
            "MCP 服务器按新配置增删了"
        );
        self.mcp.statuses()
    }

    /// `POST /v1/mcp/reconnect`（`docs/mcp.md` §2.5）：点名的服务器（空 = 全部）断开重连。
    pub async fn reconnect_mcp(
        &self,
        servers: &[String],
    ) -> Result<Vec<komo_kernel::protocol::http::McpServerStatus>, String> {
        let statuses = self.mcp.reconnect(servers).await?;
        let added = self.chats.tool_executor.install(self.mcp.new_tools());
        if !added.is_empty() {
            tracing::info!(
                tools = added.len(),
                "MCP 服务器重连后挂上了新工具，从下一条 Run 起可用"
            );
            self.refresh_skills_prompt();
        }
        self.settle_connect_cards().await;
        Ok(statuses)
    }

    /// 按**当前**快照重装 skill 注册表（§5.6）。
    pub fn refresh_skills_prompt(&self) {
        let snapshot = self.snapshot();
        let tool_names = self.tool_names();
        let fresh = skills_registry(&snapshot, self.shared_home.as_deref());
        let mut current = self.chats.skills.write().expect("skills 注册表");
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
            if config.context_window.is_some() || config.driver().is_some() {
                continue;
            }
            let key = crate::chat::agent_env::windows::key_of(config);
            if !self.chats.windows.begin(&key) {
                continue;
            }
            let chats = Arc::clone(&self.chats);
            let config = config.clone();
            let alias = alias.to_string();
            let factory = llm_factory(&snapshot, &self.config, &self.caps);
            tokio::spawn(async move {
                let result = komo_llm::probe_context_window(&factory, &config).await;
                let outcome = match result {
                    Ok(Some(window)) => crate::chat::agent_env::windows::WindowState::Found(window),
                    Ok(None) => crate::chat::agent_env::windows::WindowState::Missing,
                    Err(error) => {
                        tracing::warn!(alias, %error, "探测模型上下文窗口失败；可在 model.<alias>.context_window 里写明");
                        crate::chat::agent_env::windows::WindowState::Failed(error.to_string())
                    }
                };
                chats.windows.finish(key, outcome);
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
        home.join(crate::config::SEALED_ENV_FILE),
        home.join(komo_store::vault::VAULT_FILE),
        crate::library::dir(home),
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
) -> crate::agent::skills::SkillRegistry {
    let home = match shared_home {
        Some(home) => Some(home.to_path_buf()),
        None => crate::config::user_home().ok(),
    };
    crate::agent::skills::SkillRegistry::from_snapshot(snapshot, home.as_deref())
}

/// 系统提示里那一块目录行（§5.6）。
pub(crate) fn skills_block(
    registry: &crate::agent::skills::SkillRegistry,
    tool_names: &[String],
) -> Option<String> {
    registry.prompt_block(&crate::agent::skills::OfferContext::here(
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

/// 对话用的无状态模型后端（`ModelStream`）：按配置路由，**每次请求用当前这份凭证**。
///
/// `DurableCore` 先于 `App` 造好，拿走的后端换不掉，所以由它自己跟着配置走：重载会换一份新的凭证，
/// 发现不是造实例时的那份就重建。在网页里填或换密钥因此不用重启；请求里冻结的模型与 effort 不受影响。
pub struct ConfiguredStream {
    config: Arc<ConfigHolder>,
    caps: EffortCapabilities,
    built: std::sync::Mutex<(Arc<komo_llm::Secrets>, Arc<dyn komo_llm::ModelStream>)>,
}

impl ConfiguredStream {
    pub fn new(config: Arc<ConfigHolder>, caps: EffortCapabilities) -> Self {
        let secrets = config.secrets();
        let stream = build_stream(&config, &caps);
        ConfiguredStream {
            config,
            caps,
            built: std::sync::Mutex::new((secrets, stream)),
        }
    }

    fn current(&self) -> Arc<dyn komo_llm::ModelStream> {
        let secrets = self.config.secrets();
        let mut built = self.built.lock().expect("锁没中毒");
        if !Arc::ptr_eq(&built.0, &secrets) {
            *built = (secrets, build_stream(&self.config, &self.caps));
        }
        Arc::clone(&built.1)
    }
}

#[async_trait::async_trait]
impl komo_llm::ModelStream for ConfiguredStream {
    async fn stream(
        &self,
        request: &komo_llm::ModelRequest<'_>,
        progress: &mut (dyn for<'m> FnMut(&'m komo_kernel::durable::AssistantMessage) + Send),
    ) -> Result<komo_kernel::durable::AssistantMessage, komo_kernel::types::turn::LlmError> {
        self.current().stream(request, progress).await
    }
}

fn build_stream(
    config: &ConfigHolder,
    caps: &EffortCapabilities,
) -> Arc<dyn komo_llm::ModelStream> {
    let snapshot = config.current();
    let factory = llm_factory(&snapshot, config, caps);
    match komo_llm::RoutingStream::from_snapshot(&snapshot, factory) {
        Ok(routing) => Arc::new(routing),
        Err(error) => {
            tracing::warn!(%error, "模型后端造不出来：Gateway 照常启动，模型调用会报这个错");
            Arc::new(komo_llm::RoutingStream::lazy(llm_factory(
                &snapshot, config, caps,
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

#[cfg(test)]
mod configured_stream_tests {
    use super::*;
    use crate::config::testing::{Fixture, write};

    /// 填或换密钥之后，下一次请求就用新的；没重载时沿用同一个实例。
    #[test]
    fn a_reload_rebuilds_the_chat_backend_with_the_new_credentials() {
        let fixture = Fixture::valid();
        write(&fixture.sources().env, "");
        let config = Arc::new(fixture.holder());
        let stream = ConfiguredStream::new(Arc::clone(&config), EffortCapabilities::builtin());
        let before = stream.current();
        assert!(Arc::ptr_eq(&before, &stream.current()));

        write(&fixture.sources().env, &Fixture::env_text());
        config.reload().unwrap();
        let after = stream.current();
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(Arc::ptr_eq(
            &stream.built.lock().unwrap().0,
            &config.secrets()
        ));
    }
}

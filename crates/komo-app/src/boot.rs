//! 业务启动序列：Gateway 与进程内测试驱动共用的一条装配路径。
//!
//! Gateway 的 `Notifier`（`PushService`）要先拿到 `Db`，所以序列分三段，
//! 接入层在段与段之间插自己的事（解析 home、实例锁、迁移准备、读配置都在 `Boot::open` 之前）：
//!
//! ```text
//! Boot::open     建 workspaces → 开 aux.db → 造工具 / codemode / MCP → 造槽 → 开 DurableCore
//!   ↓ （接入层用 `boot.db()` 造 Notifier）
//! Boot::assemble App::assemble → bot::migrate::finish（Phase 2）
//!   ↓ （接入层造自己的状态，绑端口、写发现文件）
//! Booted::recover        wire → feed → attention → lifecycle::boot → chat::watch::reattach → resume → 窗口探测
//! Booted::start_background  warm_aux_db → automation::look_around::sync_jobs → background::spawn
//! ```
//!
//! 停机是 [`close_durable`]：带超时地关 `durable.db`，其余（发现文件、实例锁）归接入层。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::traits::{Clock, LlmClient, Shutdown, Tool};
use komo_llm::{EffortCapabilities, ModelStream};
use komo_store::Db;
use komo_tools::tools::detach::DetachSlot;

use crate::config::{BotMigrationState, ConfigHolder};
use crate::durable::DurableCore;
use crate::notify::Notifier;
use crate::runtime::assemble::{AppSlot, build_hooks, build_orchestration, new_slot, wire};
use crate::{AUX_DB_FILE, App, AppAssembly, ConfiguredStream, protected_paths};

#[derive(Debug, thiserror::Error)]
pub enum BootError {
    /// 打不开库（`aux.db` / `durable.db`）或迁移收尾失败。
    #[error("打不开数据库：{0}")]
    Store(String),
    #[error("装配失败：{0}")]
    Assemble(String),
}

/// 起业务层要的东西。
pub struct BootOptions {
    pub home: PathBuf,
    pub config: Arc<ConfigHolder>,
    pub clock: Arc<dyn Clock>,
    pub instance_id: String,
    /// 测试注入的无状态模型后端（harness 的主模型）；`None` = 按配置造路由后端。
    pub stream: Option<Arc<dyn ModelStream>>,
    /// 测试注入的模型后端；`None` = 按配置造。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// 测试注入的记忆后端；`None` = 按 `[memory.hindsight]` 造（没配就没有）。
    pub memory_backend: Option<Arc<dyn crate::memory::Backend>>,
    /// 共享 agent 目录（`~/.agents/skills`）按哪个家目录算；`None` = 当前用户的家目录（§5.6）。
    pub shared_home: Option<PathBuf>,
    /// `prepare_bot_migration` 的结果，Phase 2 在 `Boot::assemble` 里收尾。
    pub prepared_migration: Option<BotMigrationState>,
    /// 注入的模型是脚本替身时由调用方置 true（`test_support::scripted_stream` 判定）：打开 `App` 的脚本化工具开关。
    #[cfg(any(test, feature = "test-support"))]
    pub scripted_tools: bool,
}

/// 第一段：库与引擎已开，`App` 还没装。
pub struct Boot {
    options: BootOptions,
    caps: EffortCapabilities,
    db: Db,
    tools: Vec<Arc<dyn Tool>>,
    codemode: Option<komo_tools::codemode::Worker>,
    mcp: Arc<komo_tools::mcp::McpHub>,
    detach_slot: Arc<DetachSlot>,
    slot: AppSlot,
    core: Arc<DurableCore>,
}

impl Boot {
    pub async fn open(options: BootOptions) -> Result<Boot, BootError> {
        let snapshot = options.config.current();

        // 数据目录的骨架。**`workspaces/` 必须真的存在**：它是会话默认的 cwd（§12），
        // 少了它每一次 shell 的 spawn 都以 ENOENT 失败，而报错只会说是程序
        // 起不来——一个把人引偏的结论。建不出来不让整台 Gateway 起来：别的工具照常，
        // 这一条报在日志里（与向量端点的处理同一个取舍）。
        if let Err(error) = std::fs::create_dir_all(&snapshot.paths.workspaces_dir) {
            tracing::warn!(
                dir = %snapshot.paths.workspaces_dir.display(),
                %error,
                "工作目录建不出来，shell 会在这一步上失败"
            );
        }

        // 打开 aux.db（cron / 投递 / memory / 幂等键这些辅助表，toasty + Turso MVCC；Turso 对 db 文件持进程
        // 独占锁，所以这一步也再证一次只有一个实例）；`durable.db` 在下面随工具一起打开。
        let db_path = options.home.join(AUX_DB_FILE);
        let db = Db::connect(&db_path)
            .await
            .map_err(|error| BootError::Store(format!("{}：{error}", db_path.display())))?;

        // 转后台的接手方要等整份状态才造得出来：`bash` 先拿着空槽，`wire` 再接上。
        let detach_slot = Arc::new(DetachSlot::default());
        // 钩子、保险库要等 `App` 造好才找得到它，环用槽断开（`runtime::assemble`）。
        let slot = new_slot();
        let (tools, codemode, mcp) =
            build_tools(&options.config, &options.instance_id, &detach_slot, &slot);

        let caps = EffortCapabilities::builtin();
        let stream = options.stream.clone().unwrap_or_else(|| {
            Arc::new(ConfiguredStream::new(
                Arc::clone(&options.config),
                caps.clone(),
            ))
        });
        let stream = Arc::new(komo_llm::telemetry::Measured(stream));
        let core = DurableCore::open(
            &options.home,
            Arc::clone(&options.clock),
            crate::runtime::driver::DrivenStream::over(stream),
            build_hooks(&slot),
            build_orchestration(&slot),
            codemode.clone(),
        )
        .await
        .map_err(|error| BootError::Store(format!("durable.db：{error}")))?;

        Ok(Boot {
            options,
            caps,
            db,
            tools,
            codemode,
            mcp,
            detach_slot,
            slot,
            core,
        })
    }

    /// `aux.db` 的句柄：接入层用它造自己的 [`Notifier`]。
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// 装配 [`App`] 并做 Phase 2 迁移收尾。任一步失败先关 `durable.db` 再返回错误
    /// （放掉 Turso 的文件锁）。
    pub async fn assemble(self, notifier: Arc<dyn Notifier>) -> Result<Booted, BootError> {
        let Boot {
            options,
            caps,
            db,
            tools,
            codemode,
            mcp,
            detach_slot,
            slot,
            core,
        } = self;
        let BootOptions {
            home,
            config,
            clock,
            instance_id,
            stream: _,
            llm,
            memory_backend,
            shared_home,
            prepared_migration,
            #[cfg(any(test, feature = "test-support"))]
            scripted_tools,
        } = options;

        let app = match App::assemble(AppAssembly {
            home,
            config,
            caps,
            db,
            durable: Arc::clone(&core),
            clock,
            instance_id,
            llm,
            memory_backend,
            shared_home,
            tools,
            codemode,
            mcp,
            notifier,
        })
        .await
        {
            Ok(app) => app,
            Err(error) => {
                let _ = core.close().await;
                return Err(BootError::Assemble(error.to_string()));
            }
        };

        #[cfg(any(test, feature = "test-support"))]
        if scripted_tools {
            app.enable_scripted_tools();
        }

        // Phase 2：在任何恢复或同步定时前把 durable.db / aux.db / Hindsight 里的旧 agent id 迁成 UUID。
        if let Err(error) = crate::bot::migrate::finish(app.bots(), prepared_migration).await {
            let _ = core.close().await;
            return Err(BootError::Store(error));
        }

        Ok(Booted {
            app,
            core,
            slot,
            detach_slot,
        })
    }
}

/// 第二段之后：`App` 已装好，等恢复与后台循环。
pub struct Booted {
    pub app: Arc<App>,
    core: Arc<DurableCore>,
    slot: AppSlot,
    detach_slot: Arc<DetachSlot>,
}

impl Booted {
    /// 引擎恢复。返回 feed 是否订阅上了（Gateway 忽略，进程内测试断言它）。
    ///
    /// 重启时的订阅顺序（W4a）：**订阅与看客都在引擎恢复之前就位**，恢复里结算的 run（崩溃时在飞的）
    /// 产生的终态帧才不会落在没人听的空档里。顺序有讲究：
    ///   1. feed——提交 → SSE 帧（看客读的就是它推进 hub 的帧）；
    ///   2. faulted 任务的提醒订阅（回放放后台任务里做）；
    ///   3. blob 引用检查——恢复一开始 `execute` 阶段的任务会把读不到的输出当成"没有结果"重判，
    ///      所以要先让这些任务 `faulted`；
    ///   4. 看客与未结算输入的小任务（`wait_submission` 内部会 `resume`，所以排在 3 之后）。
    pub async fn recover(&self, shutdown: &Shutdown) -> bool {
        let app = &self.app;
        let started = std::time::Instant::now();
        let mut done = started;
        let mut step = |stage: &'static str| {
            crate::telemetry::startup(stage, done.elapsed());
            done = std::time::Instant::now();
            started.elapsed().as_millis() as u64
        };
        // 把 `App` 交给钩子，然后才开始调度（编排走 harness，后台作业由 `JobRunner` 接）。
        wire(&self.slot, app, &self.detach_slot);
        crate::telemetry::watch(&self.core);
        let feed_started =
            crate::chat::feed::spawn(&self.core, &app.chats().state, &app.hub, shutdown).await;
        let feed_ms = step("recover.feed");
        crate::chat::chats::attention::spawn(app.chats(), shutdown);
        crate::chat::sessions::lifecycle::boot(app.chats()).await;
        let reconciled_ms = step("recover.reconcile");
        crate::chat::watch::reattach(app.chats()).await;
        let reattached_ms = step("recover.reattach");
        self.core.resume();
        if let Err(error) = app.cards().recover().await {
            tracing::warn!(error = %error.0.message, "上次没发完的邮件没能收尾");
        }
        let cards_ms = step("recover.cards");
        // 从恢复开始算起，各步走到哪一刻；整个启动的分段在 `Gateway 就绪` 那一行。
        tracing::info!(
            feed_ms,
            reconciled_ms,
            reattached_ms,
            cards_ms,
            "引擎恢复完成"
        );
        // 窗口探测放后台，不挡 `Gateway 就绪`。
        app.spawn_window_probes();
        feed_started
    }

    /// 后台循环：feed 与看客已在 `core.resume()` 之前起好（[`Self::recover`]），这里只起 resume 之后的。
    pub async fn start_background(&self, shutdown: &Shutdown) {
        // aux.db 的**第一次写**：只建不写的新文件，Turso 在同一进程里重开会报
        // `database is locked`（实测；写过一次就好）。生产里重启是新进程，不受影响；测试里
        // `stop` 后同一数据目录重起要靠这一下。
        if let Err(error) = self.app.warm_aux_db().await {
            tracing::warn!(%error, "aux.db 的首次写没做成");
        }
        crate::automation::look_around::sync_jobs(self.app.automations()).await;
        crate::runtime::background::spawn(&self.app, shutdown);
        self.serve_task_net(shutdown).await;
    }

    /// 写代码的任务联网用的代理（`docs/sandbox.md` §4）。起不来时任务连不上网，不影响别的。
    async fn serve_task_net(&self, shutdown: &Shutdown) {
        let config = Arc::clone(&self.app.config);
        let sock = config.jails().socket();
        let hosts = Arc::new(move || config.current().execution.task_hosts.clone());
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = komo_tools::cancel::cancelled(&shutdown) => {}
                result = komo_tools::jail::net::serve(sock, hosts) => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "任务的联网代理起不来，沙箱里的任务连不上网");
                    }
                }
            }
        });
    }
}

/// 停机时关 `durable.db`：先终止监听的进程组（登记留给下一代启动时收）、封住受理、等 invocation 走完、
/// 关库（放掉 Turso 的文件锁）。给 `drain` 这么久，超时就放手，下次启动从 checkpoint 继续。
pub async fn close_durable(core: &DurableCore, drain: Duration) {
    match tokio::time::timeout(drain, core.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "durable.db 没有干净地关掉"),
        Err(_) => tracing::warn!("durable.db 收尾超时，下次启动从 checkpoint 继续"),
    }
}

/// codemode 的 worker：当前这个可执行文件的 `__codemode-worker` 子命令，启动时解析一次
/// （`docs/codemode.md` §3）。测试进程自己不是 `komo`，用进程内 worker。
#[cfg(not(any(test, feature = "test-support")))]
fn codemode_worker() -> Option<komo_tools::codemode::Worker> {
    match komo_tools::codemode::Worker::current_exe() {
        Ok(worker) => Some(worker),
        Err(error) => {
            tracing::warn!(%error, "找不到自己的可执行文件：这台 Gateway 不挂 codemode");
            None
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn codemode_worker() -> Option<komo_tools::codemode::Worker> {
    Some(komo_tools::codemode::Worker::in_process())
}

/// 脚本里调的内置工具（read / edit / bash）。`codemode` 随 worker 一起装配（`docs/codemode.md` §3），worker 交给执行器。
/// MCP 的连接留在 [`komo_tools::mcp::McpHub`] 里，后台连：连上的服务器受理 Run 时再把工具挂进来。
fn build_tools(
    config: &Arc<ConfigHolder>,
    instance_id: &str,
    detach_slot: &Arc<DetachSlot>,
    slot: &AppSlot,
) -> (
    Vec<Arc<dyn Tool>>,
    Option<komo_tools::codemode::Worker>,
    Arc<komo_tools::mcp::McpHub>,
) {
    use komo_tools::jail::Confined;
    use komo_tools::tools::{BashTool, EditTool, ReadTool};

    let snapshot = config.current();
    let registry = Arc::new(komo_tools::recovery::ChildRegistry::new(
        snapshot.paths.runtime_dir.join("children"),
    ));
    let registration = komo_tools::tools::process::ChildRegistration {
        registry: Arc::clone(&registry),
        executor: komo_kernel::types::ids::ExecutorId::from_raw(instance_id.to_string()),
    };

    // §7 唯一的硬限制：komo 自己的状态不许被 edit 改，shell 里只读挂载（§8.10）。名单只依赖数据
    // 目录与 start-only 的路径，启动时算一次就够——热重载换不动它们。
    let protected = protected_paths(&snapshot, config.home());
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(Confined::new(Arc::new(ReadTool::new()), config.jails())),
        Arc::new(Confined::new(
            Arc::new(EditTool::new().protecting(protected.clone())),
            config.jails(),
        )),
        Arc::new(
            BashTool::new()
                .registered(registration.clone())
                .protecting(protected.clone())
                .with_komo_home(config.home().to_path_buf())
                .detaching(Arc::clone(detach_slot))
                .with_vault(crate::runtime::vault::VaultSource::new(slot))
                .jailing(config.jails()),
        ),
    ];
    tools.extend(crate::runtime::bot_tools::tools(slot));
    tools.push(crate::runtime::agents::AgentTool::on(slot, registration));
    // MCP（`docs/mcp.md` §2.2）：启动时每台服务器后台连，**不等握手**，这里一个 MCP 工具也不挂。
    // 连上的工具在受理 Run 时挂进同一份目录（`App::refresh_mcp`），之后与内置工具走
    // 同一条落账的路；被接续的 Run 调到时执行器自己等（`ToolExecutor::await_mcp`）。
    let mcp = Arc::new(komo_tools::mcp::McpHub::start(
        &snapshot.mcp,
        &config.secrets(),
        config.home(),
    ));
    // 测试专用的工具（`gate` / `unsure`，见 `test_support`）：只在测试为这个数据目录装过
    // 时才有，生产构建里这一行不存在。
    #[cfg(any(test, feature = "test-support"))]
    tools.extend(crate::test_support::test_tools(config.home()));

    // djs 引擎纯内存零 I/O，没有直接文件访问；文件读写一律走工具（由 edit / read 各自把关）。
    let codemode = codemode_worker();
    if codemode.is_some() {
        tools.push(Arc::new(komo_tools::tools::CodemodeTool::new()));
    }
    (tools, codemode, mcp)
}

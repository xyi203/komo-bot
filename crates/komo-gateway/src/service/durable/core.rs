//! [`DurableCore`]：Durable 模式下 Gateway 手里的新存储与新 harness。
//!
//! 一个 `Engine`（提交线 + 任务调度）、一个 `Harness`（受理 submission、生成与工具任务的
//! 定义）、一个 `Storage`（读不经过线）。HTTP、cron 这些入口拿它：
//! `state.core()?`（或 `state.durable.as_ref()`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use komo_kernel::durable::{ConversationId, Storage, SubmissionId, SubmissionRecord};
use komo_kernel::traits::Clock;
use komo_kernel::types::tool::InterjectSignal;
use komo_llm::ModelStream;
use komo_runtime::durable::harness::{AgentHooks, Harness, HarnessDeps, OrchestrationHooks};
use komo_runtime::durable::{DurableError, Engine, EngineOptions, Registry};
use komo_store::durable::TursoStorage;
use komo_tools::codemode::Worker;

pub struct DurableCore {
    pub engine: Arc<Engine>,
    pub harness: Harness,
    /// 已提交状态的读口（读不经过提交线）。
    pub storage: Arc<dyn Storage>,
    pub clock: Arc<dyn Clock>,
    /// 数据目录：`durable.db` 在这里，blob 在 `sessions/{uuid}/`。
    pub home: PathBuf,
    pub(super) fork_files:
        Mutex<HashMap<ConversationId, Arc<komo_kernel::types::resource::InheritedFiles>>>,
    closed: AtomicBool,
    /// 用户插话的旗子，按 conversation 一面（`bash` 转后台，`docs/slim.md` §5）。
    interjections: Mutex<HashMap<ConversationId, InterjectSignal>>,
    /// faulted 任务的索引（W4a，`interventions`）：开库时接上提交订阅。
    pub(crate) faults: Arc<crate::app::chat::interventions::FaultIndex>,
    /// [`App`] 的槽（`assemble::wire` 填）：提交输入时核对规范文件是不是改过、以及推送通知都要读
    /// `App`，而 `DurableCore` 先于它造出来。
    pub(crate) app: OnceLock<super::assemble::AppSlot>,
    /// 还没落账的 `!` 命令（只在内存里，`shell`）：停机时先终止它们、等它们落账，再关提交线。
    pub(crate) shells: crate::app::chat::submit::shell::RunningShells,
    /// feed 推过的最近事件：重连补读先看它（`feed::backfill_recent`）。
    pub(crate) recent: Arc<crate::app::chat::feed::RecentEvents>,
    /// `GET /v1/usage` 的读缓存：开库时接上提交订阅，写了 entry 的 conversation 随提交作废。
    pub(crate) usage: Arc<crate::app::activity::usage_report::UsageCache>,
    /// `GET /v1/session-search` 的读缓存，同上。
    pub(crate) search: Arc<crate::app::chat::sessions::search::SearchCache>,
    /// 测试用：受理一律走读整棵树的落点路径，好与快速路径比对（`submit::land`）。
    #[cfg(test)]
    pub(crate) full_tree_landing: AtomicBool,
}

impl std::fmt::Debug for DurableCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableCore")
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl DurableCore {
    /// 打开 `<home>/durable.db` 并起引擎。**调度此刻是暂停的**：[`App`] 接好之后由
    /// `service::start` 调 [`Self::resume`]（钩子要先能找到 `App`，见 `assemble`）。
    pub async fn open(
        home: &Path,
        clock: Arc<dyn Clock>,
        stream: Arc<dyn ModelStream>,
        hooks: Arc<dyn AgentHooks>,
        orchestration: Arc<dyn OrchestrationHooks>,
        codemode: Option<Worker>,
    ) -> Result<Arc<DurableCore>, DurableError> {
        let storage: Arc<dyn Storage> = Arc::new(TursoStorage::open(home).await?);
        let deps = HarnessDeps::new(hooks, stream)
            .with_orchestration(orchestration)
            .with_codemode(codemode);
        let harness = Harness::new(deps);
        let registry = Registry::new();
        harness.install(&registry);
        let engine = Engine::open(
            Arc::clone(&storage),
            registry,
            Arc::clone(&clock),
            EngineOptions {
                hooks: harness.hooks(),
                ..Default::default()
            },
        )
        .await?;
        let faults = Arc::new(crate::app::chat::interventions::FaultIndex::default());
        {
            // 订阅在引擎调度开始之前接上：之后出现的 faulted 任务一个不漏（Drop 不退订，随线一起清）。
            let faults = Arc::clone(&faults);
            let _ = engine
                .line()
                .subscribe_commits(move |publication| faults.observe(&publication.writes));
        }
        let usage = Arc::new(crate::app::activity::usage_report::UsageCache::new(
            crate::app::activity::usage_report::USAGE_CACHE_BUDGET,
        ));
        {
            // 同上：在调度开始之前接上，之后的 entry 写入一条不漏地作废缓存。
            let usage = Arc::clone(&usage);
            let _ = engine
                .line()
                .subscribe_commits(move |publication| usage.observe(&publication.writes));
        }
        let search = Arc::new(crate::app::chat::sessions::search::SearchCache::new(
            crate::app::chat::sessions::search::SEARCH_CACHE_BUDGET,
        ));
        {
            let search = Arc::clone(&search);
            let _ = engine
                .line()
                .subscribe_commits(move |publication| search.observe(&publication.writes));
        }
        Ok(Arc::new(DurableCore {
            engine: Arc::new(engine),
            harness,
            storage,
            clock,
            home: home.to_path_buf(),
            closed: AtomicBool::new(false),
            fork_files: Mutex::default(),
            interjections: Mutex::new(HashMap::new()),
            faults,
            app: OnceLock::new(),
            shells: crate::app::chat::submit::shell::RunningShells::default(),
            recent: Arc::default(),
            usage,
            search,
            #[cfg(test)]
            full_tree_landing: AtomicBool::new(false),
        }))
    }

    /// `assemble::wire` 接上 [`App`] 的槽（只接一次）。
    pub(super) fn attach_app(&self, slot: &super::assemble::AppSlot) {
        let _ = self.app.set(Arc::clone(slot));
    }

    /// 接上之后的 [`App`]；还没接或已经释放是 `None`。
    pub(crate) fn app(&self) -> Option<Arc<crate::app::App>> {
        self.app
            .get()
            .and_then(|slot| super::hooks::app_of(slot).ok())
    }

    /// Session 目录的根（当前配置的 `paths.sessions_dir`）；还没接上 [`App`] 是 `None`。
    pub fn sessions_dir(&self) -> Option<PathBuf> {
        self.app()
            .map(|app| app.snapshot().paths.sessions_dir.clone())
    }

    /// 开始（或继续）调度。幂等。
    pub fn resume(&self) {
        self.engine.resume();
    }

    /// 等一个 submission settle（`done` 或 `unanswered`）。
    pub async fn wait_submission(
        &self,
        id: SubmissionId,
    ) -> Result<SubmissionRecord, DurableError> {
        self.harness.wait(&self.engine, id).await
    }

    /// 这个 conversation 的插话旗（没有就造一面）。工具环境里放的就是它。
    pub fn interjection(&self, conversation: ConversationId) -> InterjectSignal {
        self.interjections
            .lock()
            .expect("插话旗表")
            .entry(conversation)
            .or_default()
            .clone()
    }

    /// 放下旗子：新的一段（下一次模型请求）从没有插话开始——插话并进去以后自然落下，
    /// 没人看的旧旗不会让后面每条命令都提前转后台。
    pub fn lower_interjection(&self, conversation: ConversationId) {
        if let Some(signal) = self
            .interjections
            .lock()
            .expect("插话旗表")
            .get(&conversation)
        {
            signal.take();
        }
    }

    /// 用户往忙着的对话会话里插话了：前台的长 `bash` 提前转后台，别让这句话等它跑完。
    pub fn interject(&self, conversation: ConversationId) {
        self.interjection(conversation).raise();
    }

    /// 关闭：先终止还没落账的 `!` 命令（各自把"停机时被终止"落进历史）、让编排钩子终止自己起的进程
    /// （登记留给下一代对账），再封住受理、等已受理的提交结算与 invocation 走完、关库（放掉 Turso 的
    /// 文件锁）。幂等：第二次调用什么都不做。
    pub async fn close(&self) -> Result<(), DurableError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.shells.shutdown().await;
        self.harness.deps().orchestration.shutdown().await;
        self.engine.close().await
    }
}

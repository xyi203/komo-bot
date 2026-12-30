//! [`DurableCore`]：Durable 模式下 Gateway 手里的新存储与新 harness。
//!
//! 一个 `Engine`（提交线 + 任务调度）、一个 `Harness`（受理 submission、生成与工具任务的
//! 定义）、一个 `Storage`（读不经过线）。HTTP、cron 这些入口拿它：
//! `state.core()?`（或 `state.durable.as_ref()`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use futures_util::future::BoxFuture;
use komo_kernel::durable::{ConversationId, Storage, SubmissionId, SubmissionRecord};
use komo_kernel::traits::Clock;
use komo_kernel::types::tool::InterjectSignal;
use komo_llm::ModelStream;
use komo_runtime::durable::harness::{AgentHooks, Harness, HarnessDeps, OrchestrationHooks};
use komo_runtime::durable::{DurableError, Engine, EngineOptions, Registry};
use komo_store::durable::TursoStorage;
use komo_tools::codemode::Worker;

use crate::base::Base;

/// 关闭前的收尾回调：只许捕获自己要用的那一份状态，别握着 `DurableCore`（否则成环）。
type CloseHook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

pub struct DurableCore {
    pub engine: Arc<Engine>,
    pub harness: Harness,
    /// 已提交状态的读口（读不经过提交线）。
    pub storage: Arc<dyn Storage>,
    pub clock: Arc<dyn Clock>,
    /// 数据目录：`durable.db` 在这里，blob 在 `sessions/{uuid}/`。
    pub home: PathBuf,
    pub(crate) fork_files:
        Mutex<HashMap<ConversationId, Arc<komo_kernel::types::resource::InheritedFiles>>>,
    closed: AtomicBool,
    /// 用户插话的旗子，按 conversation 一面（`bash` 转后台，`docs/slim.md` §5）。
    interjections: Mutex<HashMap<ConversationId, InterjectSignal>>,
    /// [`Base`] 的槽（`runtime::assemble::wire` 填）：提交输入时核对规范文件是不是改过、以及推送通知都要读
    /// 配置与仓储，而 `DurableCore` 先于 `Base` 造出来；`Base` 又握着 `DurableCore`，环用 `Weak` 断开。
    pub(crate) base: OnceLock<Weak<Base>>,
    /// 停机时、封住提交线之前要先做的收尾（`before_close` 登记，`close` 按登记顺序各跑一次）。
    before_close: Mutex<Vec<CloseHook>>,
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
    /// 打开 `<home>/durable.db` 并起引擎。**调度此刻是暂停的**：[`crate::App`] 接好之后由
    /// `boot` 调 [`Self::resume`]（钩子要先能找到 `App`，见 `runtime::assemble`）。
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
        Ok(Arc::new(DurableCore {
            engine: Arc::new(engine),
            harness,
            storage,
            clock,
            home: home.to_path_buf(),
            closed: AtomicBool::new(false),
            fork_files: Mutex::default(),
            interjections: Mutex::new(HashMap::new()),
            base: OnceLock::new(),
            before_close: Mutex::new(Vec::new()),
            #[cfg(test)]
            full_tree_landing: AtomicBool::new(false),
        }))
    }

    /// `runtime::assemble::wire` 接上 [`Base`]（只接一次）。
    pub(crate) fn attach_base(&self, base: &Arc<Base>) {
        let _ = self.base.set(Arc::downgrade(base));
    }

    /// 接上之后的 [`Base`]；还没接或已经释放是 `None`。
    pub(crate) fn base(&self) -> Option<Arc<Base>> {
        self.base.get().and_then(Weak::upgrade)
    }

    /// Session 目录的根（当前配置的 `paths.sessions_dir`）；还没接上 [`Base`] 是 `None`。
    pub fn sessions_dir(&self) -> Option<PathBuf> {
        self.base()
            .map(|base| base.snapshot().paths.sessions_dir.clone())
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

    /// 用户往忙着的对话会话里插话了：前台的长 `bash` 或脚本提前转后台，别让这句话等它跑完。
    pub fn interject(&self, conversation: ConversationId) {
        self.interjection(conversation).raise();
    }

    /// 登记一个关闭前的收尾：`close` 在编排钩子收尾、封住受理之前，按登记顺序各跑一次并等它做完。
    /// 上层状态（比如还没落账的 `!` 命令）靠它在提交线关闭之前把自己的事落账。
    pub fn before_close(&self, hook: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static) {
        self.before_close
            .lock()
            .expect("关闭前回调表")
            .push(Box::new(hook));
    }

    /// 关闭：先跑登记的关闭前收尾（对话层：终止还没落账的 `!` 命令，各自把"停机时被终止"落进历史）、
    /// 让编排钩子终止自己起的进程（登记留给下一代对账），再封住受理、等已受理的提交结算与 invocation
    /// 走完、关库（放掉 Turso 的文件锁）。幂等：第二次调用什么都不做。
    pub async fn close(&self) -> Result<(), DurableError> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let hooks = std::mem::take(&mut *self.before_close.lock().expect("关闭前回调表"));
        for hook in hooks {
            hook().await;
        }
        self.harness.deps().orchestration.shutdown().await;
        self.engine.close().await
    }
}

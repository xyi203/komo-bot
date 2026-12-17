//! `Engine`：一条提交线 + 任务调度器，对外的入口。

use std::sync::Arc;

use komo_kernel::durable::task::RESTART_LIMIT;
use komo_kernel::durable::{
    ConversationId, DocumentAddress, DocumentScope, Storage, TaskId, TaskRecord,
};
use komo_kernel::traits::Clock;
use serde_json::{Value, json};

use super::error::DurableError;
use super::kind::{NoHooks, Registry, Reporter, TaskHooks};
use super::line::{Line, TxFuture};
use super::scheduler::{AbortOutcome, Sched, TaskInspection};
use super::tx::Tx;

pub struct EngineOptions {
    /// 关闭时是否关掉底层 `Storage`（测试里"重启"要在同一个内存存储上重开，所以可以不关）。
    pub close_storage: bool,
    pub report: Reporter,
    pub hooks: Arc<dyn TaskHooks>,
    /// 崩溃循环保护：一个任务连续被崩溃打断这么多次就停住（`BlockedReason::RestartLimit`）。
    pub restart_limit: u32,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            close_storage: true,
            report: Arc::new(|_| {}),
            hooks: Arc::new(NoHooks),
            restart_limit: RESTART_LIMIT,
        }
    }
}

/// 引擎自己的状态（库级单例 document，Session 作用域、没有 key）：`{ "closed": bool }`。
///
/// 崩溃循环保护靠它分辨"上一代是干净关闭的"：开库时读出来、在同一笔提交里改成 `closed: false`
/// （先于任何任务恢复落盘），[`Engine::close`] 等 invocation 全部走完后在最后一笔提交里写回
/// `closed: true`。所以读到 `true` 只可能是上一代确实走完了关闭；关闭没落下（被杀、断电、线失败）
/// 读到的就是 `false`，按崩溃给幸存的 `running` 任务多算一次——标记丢失只会偏保守，不会漏算。
/// 从没有过这份 document（新库，或第一次升级到带这个保护的版本）不算崩溃：存量的 `running`
/// 不知道上一代是怎么停的，不给它们凭空记一次。
pub const ENGINE_KIND: &str = "komo.engine";
pub const ENGINE_VERSION: u32 = 1;

pub fn engine_address() -> DocumentAddress {
    DocumentAddress {
        kind: ENGINE_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

/// 读到的引擎状态说明上一代崩溃了吗（见 [`ENGINE_KIND`]）。
pub fn crashed_before(state: Option<&Value>) -> bool {
    state.is_some_and(|value| value.get("closed").and_then(Value::as_bool) != Some(true))
}

pub fn engine_state(closed: bool) -> Value {
    json!({ "closed": closed })
}

pub struct Engine {
    line: Line,
    sched: Arc<Sched>,
    close_storage: bool,
}

impl Engine {
    /// 打开：读出活任务、把幸存的 `running` 改回 `pending`。调度默认暂停，调 [`Engine::resume`]
    /// 开始。开库失败时线会被封口，不留下订阅。
    pub async fn open(
        storage: Arc<dyn Storage>,
        registry: Registry,
        clock: Arc<dyn Clock>,
        options: EngineOptions,
    ) -> Result<Self, DurableError> {
        let line = Line::new(storage, clock);
        let sched = Sched::new(
            line.clone(),
            registry,
            options.report,
            options.hooks,
            options.restart_limit,
        );
        if let Err(error) = sched.open().await {
            line.seal();
            return Err(error);
        }
        Ok(Self {
            line,
            sched,
            close_storage: options.close_storage,
        })
    }

    /// 不绑定 invocation 的提交、等待与 abort，归到 `conversation`（gateway 收转后台脚本的尾用）。
    pub fn detached(
        &self,
        conversation: komo_kernel::durable::ConversationId,
    ) -> super::runtime::DetachedRuntime {
        super::runtime::DetachedRuntime::new(self.sched.clone(), conversation)
    }

    pub fn line(&self) -> &Line {
        &self.line
    }

    /// 已提交的活动上下文，与任务阶段共享增量缓存。
    pub async fn context(
        &self,
        conversation: ConversationId,
        at: Option<komo_kernel::durable::EntryId>,
    ) -> Result<Arc<komo_kernel::durable::ContextView>, DurableError> {
        self.sched.contexts.view(&self.line, conversation, at).await
    }

    /// 在同一个 cutoff 读取活动上下文及其原始记录，用于解析 fork 继承的结构化引用。
    pub async fn context_range(
        &self,
        conversation: ConversationId,
        at: komo_kernel::durable::EntryId,
    ) -> Result<
        (
            Arc<Vec<komo_kernel::durable::EntryRecord>>,
            Arc<komo_kernel::durable::ContextView>,
        ),
        DurableError,
    > {
        self.sched
            .contexts
            .range(&self.line, conversation, Some(at))
            .await
    }

    /// 开始（或继续）调度。幂等。
    pub fn resume(&self) {
        self.sched.resume();
    }

    /// 线失败的原因（存储错误让整条线失败，spec §10.1）。
    pub fn failure(&self) -> Option<DurableError> {
        self.line.failure()
    }

    /// 一次不绑定任务的提交。
    pub async fn commit<T: Send>(
        &self,
        f: impl for<'a> FnOnce(&'a mut Tx) -> TxFuture<'a, T> + Send,
    ) -> Result<T, DurableError> {
        self.line.commit(None, f).await
    }

    /// `abortTask`：提交 abort 标记，join run invocation；之后用 [`Engine::wait_for_task`] 等结局。
    pub async fn abort_task(&self, id: TaskId) -> Result<AbortOutcome, DurableError> {
        self.sched.abort(id, false).await
    }

    /// 放行一个因崩溃循环保护停住的任务（pi 的 `retryTask`）：计数归零，回到可调度。不是被停住的
    /// （没到上限、已终结、不存在）返回 `false`，什么都不写。
    pub async fn retry_task(&self, id: TaskId) -> Result<bool, DurableError> {
        self.sched.retry(id).await
    }

    /// 给没有 invocation 在跑的活任务写 `faulted`（见 `Sched::fault_idle`）。
    pub async fn fault_idle_task(
        &self,
        id: TaskId,
        message: impl Into<String>,
    ) -> Result<bool, DurableError> {
        self.sched.fault_idle(id, message.into()).await
    }

    pub async fn wait_for_task(&self, id: TaskId) -> Result<TaskRecord, DurableError> {
        self.sched.wait_for_task(id).await
    }

    /// 等范围里没有活的非后台任务；`None` 是从每个没有所有者的 conversation 出发。
    pub async fn wait_for_idle(
        &self,
        conversation: Option<ConversationId>,
    ) -> Result<(), DurableError> {
        self.sched.wait_for_idle(conversation).await
    }

    /// `Conversation.abort()`：等被标记的任务终结（不等取消之后起的后继 run）；`background` 时穿过后台边界。
    pub async fn abort_conversation(
        &self,
        conversation: ConversationId,
        background: bool,
    ) -> Result<(), DurableError> {
        self.sched
            .abort_conversation(conversation, background)
            .await
    }

    /// 每条活任务与调度器眼里它现在的状态（运行中 / 在等 / 被阻塞 / 可跑）。
    pub fn inspect(&self) -> Vec<TaskInspection> {
        self.sched.inspect_now()
    }

    /// 关闭：封住受理与 reservation，通知 invocation，等已受理的提交结算、invocation 走完，
    /// 记下干净关闭（[`ENGINE_KIND`]），再（按选项）关存储。不写任何任务结局，任务留在
    /// `running`，重开后从 checkpoint 继续，且不算被崩溃打断。
    pub async fn close(&self) -> Result<(), DurableError> {
        self.line.seal();
        self.sched.join().await;
        self.line
            .finish_close_with(self.close_storage, |tx| {
                Box::pin(async move {
                    tx.put_document(engine_address(), ENGINE_VERSION, engine_state(true))
                        .await
                })
            })
            .await
    }
}

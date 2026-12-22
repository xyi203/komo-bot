//! `OrchestrationHooks` 的 App 实现（worker 交回要 agent / App 侧才有的东西；后台作业的进程）。
//!
//! - `check_effort`：只给 `effort` 时选定的模型只有 App 知道（Agent 的默认，或任务上一次的），
//!   按它的档位校验（`EffortCapabilities`）。
//! - `contract_block`：直接调 `komo_agent` 的 `task_contract_block`，免得两处文字漂移。
//! - `stop_job`：委托给 [`JobRunner`]（进程、进程组、遗留进程核对都是它的事，`background/jobs.rs` 实现）。
//! - `worker_reported`：worker 交回时在 runtime 的收尾提交闭包内写 Item 的 report 评论
//!   （`item::notes::append_report`），与 `task.result` 同一次提交。
//! - `boot` / `shutdown` / `detacher`：同样委托给它——启动时核对上一代遗留的进程、停机时终止进程组、
//!   `bash` 转后台与 codemode 让出的接手方。

use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::durable::ConversationId;
use komo_kernel::types::delegate::DelegateContract;
use komo_kernel::types::model::Effort;
use komo_runtime::durable::harness::{JobError, OrchestrationHooks, WorkerReport};
use komo_runtime::durable::{DurableError, Tx};
use komo_tools::tools::detach::Detacher;

use super::assemble::AppSlot;
use super::hooks::app_of;
use crate::chat::agent_env;

/// 后台作业的进程那一半（`docs/slim.md` §5）：runtime 只管登记，进程归这里。
///
/// 结束时实现调 `Harness::finish_job`，启动时调一次 `Harness::reconcile_jobs`——这些都不在这个 trait 上。
#[async_trait]
pub trait JobRunner: Send + Sync {
    /// 终止作业的进程组并**等进程组确认退出**。幂等：已经没有的也算成功。
    async fn stop(&self, id: u64) -> Result<(), JobError>;

    /// 启动时、对账（`Harness::reconcile_jobs`）之前调一次：核对并终止上一代遗留的进程组。
    async fn boot(&self) {}

    /// 停机时、引擎关闭之前调一次：终止全部进程组，登记原样留给下一代。
    async fn shutdown(&self) {}

    /// `bash` 转后台与 codemode 让出的接手方（`docs/slim.md` §5）。
    fn detacher(&self) -> Option<Arc<dyn Detacher>> {
        None
    }
}

pub struct GatewayOrchestration {
    slot: AppSlot,
    jobs: Option<Arc<dyn JobRunner>>,
}

impl GatewayOrchestration {
    /// `jobs = None`：这台应用没有装配后台作业。
    pub fn new(slot: AppSlot, jobs: Option<Arc<dyn JobRunner>>) -> Arc<Self> {
        Arc::new(GatewayOrchestration { slot, jobs })
    }

    fn unassembled() -> JobError {
        JobError::Failed("这台 Gateway 没有装配后台作业（JobRunner 还没接上）".into())
    }
}

#[async_trait]
impl OrchestrationHooks for GatewayOrchestration {
    async fn check_effort(
        &self,
        conversation: ConversationId,
        model: Option<&str>,
        effort: &Effort,
    ) -> Result<(), String> {
        let app = app_of(&self.slot).map_err(|e| e.to_string())?;
        let config = app.snapshot();
        let core = app.core().map_err(|e| e.to_string())?;
        let mut chosen = match model {
            Some(alias) => agent_env::catalog_model(&config, alias).map_err(|e| e.to_string())?,
            None => {
                let resolved = agent_env::resolve(&app.base, &*core.storage, conversation, &config)
                    .await
                    .map_err(|e| e.to_string())?;
                // 接着做的任务：它上一次用的模型；新派的：调用方 Agent 的默认模型。
                if resolved.is_task() {
                    resolved
                        .model(&app.chats().windows, &config)
                        .map_err(|e| e.to_string())?
                } else {
                    agent_env::profile_model(&config, &resolved.profile)
                }
            }
        };
        chosen.effort = Some(effort.clone());
        app.caps
            .check(&chosen)
            .map_err(|problem| problem.to_string())
    }

    fn contract_block(&self, contract: &DelegateContract) -> String {
        crate::agent::context::task_contract_block(contract)
    }

    async fn item_brief(&self, raw_id: &str) -> Option<String> {
        let app = app_of(&self.slot).ok()?;
        let id = komo_kernel::types::ids::ItemId::from_raw(raw_id);
        let item = app.items.get(&id).await.ok()?;
        let core = app.core().ok()?;
        let last = crate::item::notes_of(core, &id)
            .await
            .ok()
            .and_then(|notes| notes.into_iter().next_back());
        Some(crate::item::item_brief(&item, last.as_ref()))
    }

    async fn item_closed(&self, raw_id: &str) -> bool {
        let Ok(app) = app_of(&self.slot) else {
            return false;
        };
        let id = komo_kernel::types::ids::ItemId::from_raw(raw_id);
        app.items
            .get(&id)
            .await
            .is_ok_and(|item| item.status.is_closed())
    }

    /// 在 runtime 的收尾提交里执行：只读写 document（`append_report`），不等 I/O、不做表读。
    async fn worker_reported(
        &self,
        tx: &mut Tx,
        report: WorkerReport<'_>,
    ) -> Result<(), DurableError> {
        crate::item::notes::append_report(
            tx,
            report.item,
            report.handle,
            report.session,
            report.body,
            report.key,
        )
        .await
    }

    async fn stop_job(&self, id: u64) -> Result<(), JobError> {
        match &self.jobs {
            Some(runner) => runner.stop(id).await,
            None => Err(Self::unassembled()),
        }
    }

    fn detacher(&self) -> Option<Arc<dyn Detacher>> {
        self.jobs.as_ref().and_then(|runner| runner.detacher())
    }

    async fn boot(&self) {
        if let Some(runner) = &self.jobs {
            runner.boot().await;
        }
    }

    async fn shutdown(&self) {
        if let Some(runner) = &self.jobs {
            runner.shutdown().await;
        }
    }
}

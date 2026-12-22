//! 钩子与编排的装配，以及它们与 [`App`] 的断环。
//!
//! 钩子要读配置、技能、记忆——都在 [`App`] 上；而 [`App`] 要握着 `DurableCore`，
//! `DurableCore` 又握着钩子。环用 `OnceLock<Weak<App>>`（[`AppSlot`]）断开：`boot` 先建空槽、
//! 造钩子与 `DurableCore`、装配 [`App`]，**之后**才 [`wire`] 把弱引用填进去。填之前钩子被问到
//! 就干净地失败（调度此刻也还是暂停的，不会被问到）。

use std::sync::{Arc, OnceLock, Weak};

use komo_runtime::durable::harness::{AgentHooks, OrchestrationHooks};
use komo_tools::tools::detach::DetachSlot;

use super::background::jobs;
use super::{hooks, orchestration};
use crate::App;

/// 钩子拿到 [`App`] 的槽：[`App`] 要握着 `DurableCore`，`DurableCore` 又握着钩子，环用
/// `OnceLock<Weak<App>>` 断开。`DurableCore` 自己要的只是 `Base`，由 [`wire`] 另外接（`attach_base`）。
pub type AppSlot = Arc<OnceLock<Weak<App>>>;

pub fn new_slot() -> AppSlot {
    Arc::new(OnceLock::new())
}

/// 把 [`App`] 填进槽（只能填一次，重复填忽略），并把后台作业的接手方装进 `bash` 的 `DetachSlot`。
pub fn wire(slot: &AppSlot, app: &Arc<App>, detach: &DetachSlot) {
    if slot.set(Arc::downgrade(app)).is_err() {
        tracing::warn!("Durable 钩子已经接过一次，忽略这次重复设置");
    }
    let core = &app.durable;
    core.attach_base(&app.base);
    if let Some(detacher) = core.harness.deps().orchestration.detacher() {
        detach.set(detacher);
    }
}

/// `AgentHooks` 的装配点：[`hooks::GatewayHooks`]（`docs/storage-durable-d5.md` §6）。
pub fn build_hooks(slot: &AppSlot) -> Arc<dyn AgentHooks> {
    hooks::GatewayHooks::new(Arc::clone(slot))
}

/// `OrchestrationHooks` 的装配点：[`orchestration::GatewayOrchestration`]，后台作业的进程那一半
/// 是 [`jobs::GatewayJobRunner`]。
pub fn build_orchestration(slot: &AppSlot) -> Arc<dyn OrchestrationHooks> {
    let runner = jobs::GatewayJobRunner::new(Arc::clone(slot));
    orchestration::GatewayOrchestration::new(Arc::clone(slot), Some(runner))
}

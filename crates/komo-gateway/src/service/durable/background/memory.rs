//! Durable 模式下记忆要的两个接缝与后台那一拍。
//!
//! 读事件走 [`DurableSessionEvents`]（kernel 的 `legacy_events` 投影），工作队列走 [`DurableMemoryWork`]
//! （游标在 conversation 级 document `komo.memory_cursor`）；泵本身在 `crate::memory::retain`。

use std::sync::Arc;

use komo_kernel::traits::Clock;
use komo_kernel::traits::SessionEvents;
use komo_kernel::types::agent::MemoryMode;
use komo_runtime::durable::memory::{
    DurableMemoryWork, DurableSessionEvents, MemoryModes, MemoryWorkLog,
};

use super::super::DurableCore;
use crate::service::state::GatewayState;
use komo_kernel::traits::Shutdown;

/// 会话的 Agent 的记忆模式；没写 Agent 的按默认 bot。
fn memory_mode_of(
    snapshot: &komo_kernel::protocol::config::ConfigSnapshot,
    agent: Option<&str>,
) -> (MemoryMode, String) {
    let id = agent.unwrap_or(snapshot.agent.default_bot.as_str());
    match snapshot.agent.get(id) {
        Some(profile) => (profile.memory, profile.id.clone()),
        // bot 已删：不知道它原来是不是私有的，按共享写会把私有内容漏给所有 bot，干脆不写。
        None => (MemoryMode::Off, id.to_owned()),
    }
}

/// 记忆在 Durable 下要的两个接缝。`config` 供按会话的 Agent 取记忆模式。
pub fn seams(
    core: &Arc<DurableCore>,
    config: &Arc<komo_config::ConfigHolder>,
    clock: &Arc<dyn Clock>,
) -> (Arc<dyn SessionEvents>, Arc<dyn MemoryWorkLog>) {
    let events: Arc<dyn SessionEvents> =
        Arc::new(DurableSessionEvents::new(Arc::clone(&core.storage)));
    let config = Arc::clone(config);
    let modes: MemoryModes = Arc::new(move |agent: Option<&str>| {
        let snapshot = config.current();
        let (mode, agent) = memory_mode_of(&snapshot, agent);
        let scope = snapshot
            .agent
            .get(&agent)
            .and_then(|profile| profile.memory_scope.clone());
        komo_kernel::durable::records::InputMemory { agent, mode, scope }
    });
    let work: Arc<dyn MemoryWorkLog> = Arc::new(DurableMemoryWork::new(
        Arc::clone(&core.storage),
        Arc::clone(&core.engine),
        Arc::clone(clock),
        modes,
    ));
    (events, work)
}

/// 后台领取循环（`background::spawn` 末尾调用）：把空闲够久的会话的窗口交给 Hindsight。失败的 run 放回
/// pending 下一拍重试；这一拍什么都没领到是常态，不记日志。没配记忆服务时什么都不领。
pub fn spawn_tick(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(crate::memory::retain::TICK).await;
            if shutdown.is_cancelled() {
                return;
            }
            let Some(backend) = state.memory_service.backend() else {
                continue;
            };
            let idle = jiff::SignedDuration::from_secs(
                i64::try_from(state.snapshot().memory.extract_idle_secs).unwrap_or(i64::MAX),
            );
            match state
                .memory_service
                .retainer()
                .process_pending(backend, idle, crate::memory::retain::BATCH)
                .await
            {
                Ok(report) if !report.is_quiet() => tracing::info!(
                    retained = report.retained,
                    skipped = report.skipped,
                    failed = report.failed,
                    abandoned = report.abandoned,
                    "记忆交付这一轮结束"
                ),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "记忆交付这一轮没跑成"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_bot_is_not_retained_as_shared() {
        let mut snapshot = crate::service::test_support::sample_snapshot();
        let default = snapshot.agent.default_bot.clone();
        if let Some(profile) = snapshot.agent.agents.get_mut(&default) {
            profile.memory = MemoryMode::Private;
        }
        assert_eq!(
            memory_mode_of(&snapshot, None),
            (MemoryMode::Private, default)
        );
        assert_eq!(
            memory_mode_of(&snapshot, Some("gone")),
            (MemoryMode::Off, "gone".to_owned())
        );
    }
}

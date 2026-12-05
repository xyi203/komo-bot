//! Durable 模式下记忆要的两个接缝与后台那一拍。
//!
//! 读事件走 [`DurableSessionEvents`]（kernel 的 `legacy_events` 投影），工作队列走 [`DurableMemoryWork`]
//! （游标在 conversation 级 document `komo.memory_cursor`）；泵本身在 `crate::memory::retain`。

use std::sync::Arc;

use komo_kernel::traits::Clock;
use komo_kernel::traits::SessionEvents;
use komo_kernel::types::agent::MemoryMode;
use komo_memory::MemoryWorkLog;
use komo_runtime::durable::memory::{DurableMemoryWork, DurableSessionEvents, MemoryModes};

use super::super::DurableCore;
use crate::service::state::GatewayState;
use komo_kernel::traits::Shutdown;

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
        let id = agent.unwrap_or(snapshot.agent.default_agent.as_str());
        match snapshot.agent.get(id) {
            Some(profile) => (profile.memory, profile.id.clone()),
            None => (MemoryMode::Shared, id.to_owned()),
        }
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

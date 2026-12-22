//! 已交回的 worker 到期自动归档（`docs/web.md` §21）：每小时一扫，按
//! `execution.worker_retention_days` 把最近一次交回或说话已过期的 worker 归档（与网页「归档」同一条路，
//! 收进 bot 下的「已归档」，能取消归档）。在跑的、在等你的、挂着监听的、从没交回过的不动；
//! 主对话、支线对话、定时运行不归这里管。保留期 0 = 不自动归档。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::traits::Shutdown;

use crate::worker::Workers;

const SWEEP_EVERY: Duration = Duration::from_secs(3600);

pub(crate) fn spawn(workers: &Arc<Workers>, shutdown: &Shutdown) {
    let workers = Arc::clone(workers);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        loop {
            sweep(&workers).await;
            tokio::time::sleep(SWEEP_EVERY).await;
            if shutdown.is_cancelled() {
                return;
            }
        }
    });
}

async fn sweep(workers: &Workers) {
    let Ok(core) = workers.base.core() else {
        return;
    };
    let days = workers.base.snapshot().execution.worker_retention_days;
    let now = workers.base.clock.now().as_millisecond();
    match core
        .archive_expired_workers(&workers.chats.state.faults, now, days)
        .await
    {
        Ok(archived) if archived.is_empty() => {}
        Ok(archived) => tracing::info!(
            count = archived.len(),
            days,
            "已交回的 worker 过了保留期，自动归档了"
        ),
        Err(error) => tracing::warn!(%error, "这一拍没归档到期的 worker"),
    }
}

//! 后台循环（`boot::Booted::start_background` 在 `core.resume()` 之后调 [`spawn`]）：配置轮询与 SIGHUP、
//! 启动时对账后台作业、已结算输入的标题补起、`closing` 删除的补做、cron、记忆领取。
//!
//! 接入层后台任务（例如 Telegram 长轮询）不在本模块内起，由 Gateway 的 `service::start` 单独起。
//! **次序**：`feed::spawn`、`lifecycle::boot`、`chat::watch::reattach` 都在 `boot::Booted::recover` 里排在
//! `core.resume()` **之前**；本文件的 `spawn` 在 resume 之后。

pub mod global_watch;
pub mod hidden_runs;
pub mod idle;
#[cfg(test)]
mod idle_tests;
pub mod jobs;

use std::sync::Arc;

use komo_kernel::traits::Shutdown;

use crate::App;

pub fn spawn(app: &Arc<App>, shutdown: &Shutdown) {
    {
        let app = Arc::clone(app);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { crate::reload::watch(app, shutdown).await });
    }
    {
        let app = Arc::clone(app);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { crate::reload::on_sighup(app, shutdown).await });
    }
    {
        let app = Arc::clone(app);
        tokio::spawn(async move { reconcile_jobs(&app).await });
    }
    // 全局事件流：worker / 定时 / 事项清单的指纹比对（有人订阅时每秒一次）。
    {
        let app = Arc::clone(app);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { global_watch::watch(app, shutdown).await });
    }
    // W3a / W4a：看客与未结算输入的小任务已在 `core.resume()` 之前挂好（`chat::watch::reattach`）；
    // 这里只补"已结算、标题还没起"的那一窗（`chat::watch::replay_recent`）。
    {
        let app = Arc::clone(app);
        tokio::spawn(async move { crate::chat::watch::replay_recent(app.chats()).await });
    }
    // W4a：把停在 `closing` 的删除做完（启动一次，之后每几秒）。
    crate::chat::sessions::lifecycle::spawn(app.chats(), shutdown);
    // W3b：cron——启动补做上一代没做完的触发，再一分钟一扫。
    crate::automation::cron::spawn(app.automations(), shutdown);
    // W3c：记忆的后台领取（`MEMORY_TICK`）。
    crate::memory::tick::spawn_tick(app.memories(), shutdown);
    // MEMORY.md 的每日整理（`docs/lean.md` §7.9）。
    crate::automation::tidy_up::spawn(app.automations(), shutdown);
    // 看不见的后台会话：存量迁移一次，之后按保留期逻辑删除（`docs/redesign-product.md` §5）。
    hidden_runs::spawn(app, shutdown);
    // 已交回的 worker 到期自动归档（`docs/web.md` §21）。
    crate::worker::workers::spawn(app.workers(), shutdown);
    idle::spawn(app, shutdown);
}

/// 启动时收掉上一代留下的后台作业（`docs/slim.md` §5）：先让编排钩子核对并终止遗留的进程组
/// （`boot`），再对账登记里还写着 `running` 的——一律交回"已中断"，不重挂；旧登记里不是转后台的
/// 独立监听直接写成 `removed`，不交回消息。调度此刻已经开始（`core.resume()`）。
async fn reconcile_jobs(app: &Arc<App>) {
    let Ok(core) = app.core() else { return };
    core.harness.deps().orchestration.boot().await;
    let snapshot = app.snapshot();
    match core
        .harness
        .reconcile_jobs(&core.engine, |record| {
            jobs::detached::interrupted(core, &snapshot.paths.sessions_dir, record)
        })
        .await
    {
        Ok(done) if done.is_empty() => {}
        Ok(done) => tracing::info!(?done, "启动时对账了上一代的后台作业"),
        Err(error) => tracing::warn!(%error, "启动时对账后台作业失败"),
    }
}

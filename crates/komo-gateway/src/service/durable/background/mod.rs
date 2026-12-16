//! 后台循环（`service::start` 在 `core.resume()` 之后调 [`spawn`]）：配置轮询与 SIGHUP、
//! 启动时对账监听、已结算输入的标题补起、`closing` 删除的补做、cron、记忆领取。
//! 没有调度器、审计补写与周期对账（旧存储的东西）。各包往这里加过：
//!
//! - W2c：启动时对账监听（上一代遗留的进程核对 + `Harness::reconcile_monitors`），已在这里；
//! - W2b：`feed::spawn`（提交订阅 → SSE），由主控合并时补一行；
//! - W3b：cron tick；W3c：`MEMORY_TICK`；W4a：做完停在 `closing` 的删除（`lifecycle::spawn`）。
//!
//! **次序**（W4a）：`feed::spawn`、`lifecycle::boot`、`watch::reattach`
//! 都在 `service::start` 里排在 `core.resume()` **之前**；本文件的 `spawn` 在 resume 之后。

pub mod cron;
pub mod cron_watch;
pub mod hidden_runs;
mod idle;
pub mod memory;
pub mod monitor_runner;
pub mod tidy_up;
pub mod watch;
pub mod workers;

use std::sync::Arc;

use komo_kernel::traits::Shutdown;

use crate::service::state::GatewayState;

pub fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    {
        let state = Arc::clone(state);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { crate::reload::watch(state, shutdown).await });
    }
    {
        let state = Arc::clone(state);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { crate::reload::on_sighup(state, shutdown).await });
    }
    {
        let state = Arc::clone(state);
        tokio::spawn(async move { reconcile_monitors(&state).await });
    }
    // 全局事件流：worker / 监听 / 定时 / 事项清单的指纹比对（有人订阅时每秒一次）。
    {
        let state = Arc::clone(state);
        let shutdown = shutdown.clone();
        tokio::spawn(async move { crate::sse::global::watch(state, shutdown).await });
    }
    // W3a / W4a：看客与未结算输入的小任务已在 `core.resume()` 之前挂好（`watch::reattach`）；
    // 这里只补"已结算、标题还没起"的那一窗（`watch::replay_recent`）。
    {
        let state = Arc::clone(state);
        tokio::spawn(async move { watch::replay_recent(&state).await });
    }
    // W4a：把停在 `closing` 的删除做完（启动一次，之后每几秒）。
    super::sessions::lifecycle::spawn(state, shutdown);
    // W3b：cron——启动补做上一代没做完的触发，再一分钟一扫。
    cron::spawn(state, shutdown);
    // W3c：记忆的后台领取（`MEMORY_TICK`）。
    memory::spawn_tick(state, shutdown);
    // MEMORY.md 的每日整理（`docs/lean.md` §7.9）。
    tidy_up::spawn(state, shutdown);
    // Telegram 备用入口的长轮询（没配就不起，`docs/telegram.md`）。
    crate::telegram::spawn(state, shutdown);
    // 看不见的后台会话：存量迁移一次，之后按保留期逻辑删除（`docs/redesign-product.md` §5）。
    hidden_runs::spawn(state, shutdown);
    // 已交回的 worker 到期自动归档（`docs/web.md` §21）。
    workers::spawn(state, shutdown);
    idle::spawn(state, shutdown);
}

/// 启动时收掉上一代留下的监听（`docs/monitor.md` §5）：先让编排钩子核对并终止遗留的进程组
/// （`boot`），再对账登记里还写着 `running` 的——声明了 `resume_after_restart` 且还剩
/// ≥ 1 分钟的按原句柄重挂，其余交回"已中断"。调度此刻已经开始（`core.resume()`），`starting` 的
/// 登记归挂它的工具任务自己判，这里不碰。
async fn reconcile_monitors(state: &Arc<GatewayState>) {
    let Ok(core) = state.core() else { return };
    core.harness.deps().orchestration.boot().await;
    let snapshot = state.snapshot();
    match core
        .harness
        .reconcile_monitors_with(&core.engine, |record| {
            monitor_runner::detached::interrupted(core, &snapshot.paths.sessions_dir, record)
        })
        .await
    {
        Ok(done) if done.is_empty() => {}
        Ok(done) => tracing::info!(?done, "启动时对账了上一代的监听"),
        Err(error) => tracing::warn!(%error, "启动时对账监听失败"),
    }
}

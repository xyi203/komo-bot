//! Gateway 的进程状态：[`App`]（业务资源）+ 接入层资源（本机令牌、遥测、Web Push、Telegram）。
//!
//! 业务代码直接依赖 [`App`]；[`GatewayState`] 仅服务于 HTTP / Telegram / 进程启动与测试门面，
//! 并实现 `Deref<Target = App>` 减少过渡期非目标文件的改动。

use std::ops::Deref;
use std::sync::Arc;

use komo_app::config::ConfigHolder;
use komo_app::notify::{Notifier, NotifyEvent};
pub use komo_app::{
    AUX_DB_FILE, App, AppAssembly, SwappableLlm, SystemClock, UnconfiguredLlm, protected_paths,
};

/// 把纯业务通知分发给浏览器推送与 Telegram 备用入口。
pub struct OperatorNotifier {
    push: Arc<crate::push::PushService>,
    telegram: Arc<crate::telegram::Telegram>,
    config: Arc<ConfigHolder>,
}

impl std::fmt::Debug for OperatorNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperatorNotifier").finish_non_exhaustive()
    }
}

impl OperatorNotifier {
    pub fn new(
        push: Arc<crate::push::PushService>,
        telegram: Arc<crate::telegram::Telegram>,
        config: Arc<ConfigHolder>,
    ) -> Self {
        OperatorNotifier {
            push,
            telegram,
            config,
        }
    }
}

impl Notifier for OperatorNotifier {
    fn notify(&self, event: NotifyEvent) {
        let public_url = self
            .config
            .current()
            .start_only
            .oidc
            .as_ref()
            .map(|oidc| oidc.public_url.clone());
        self.telegram.notify_event(&event, public_url.as_deref());
        self.push.notify_event(&event);
    }
}

/// 一次装配出来的 Gateway：`App` + 接入层资源。
pub struct GatewayState {
    pub app: Arc<App>,
    pub token: String,
    /// OTLP 导出的状态，`run` 接上；`/healthz` 读。
    pub telemetry: std::sync::OnceLock<Arc<crate::telemetry::TelemetryStatus>>,
    /// `komo-tailscale` 的位置，测试注入；没设就用与 `komo` 同目录的那个。
    pub tailscale_bin: std::sync::OnceLock<std::path::PathBuf>,
    /// 浏览器推送：订阅、VAPID 密钥与发送（`docs/redesign.md` §1.8）。
    pub push: Arc<crate::push::PushService>,
    /// Telegram 备用入口（`docs/telegram.md`）；没配就是一个什么都不做的空壳。
    pub telegram: Arc<crate::telegram::Telegram>,
}

impl Deref for GatewayState {
    type Target = App;

    fn deref(&self) -> &Self::Target {
        &self.app
    }
}

impl GatewayState {
    /// 发出一条纯业务通知：由注入的 [`OperatorNotifier`] 各自渲染给浏览器推送与 Telegram。
    pub fn notify_operator(&self, event: NotifyEvent) {
        self.app.notify(event);
    }

    /// 按**当前**快照造一个 Cron 调度器。
    pub fn cron_scheduler(&self) -> komo_runtime::cron::CronScheduler {
        self.app.automations().cron_scheduler()
    }

    /// 这一轮扫描投出去的每一次触发都找个人盯着。
    pub async fn watch_fired(&self, fired: &[komo_runtime::cron::Fired]) {
        self.app.automations().watch_fired(fired).await;
    }

    /// 盯一次触发。
    pub fn watch_cron_run(
        &self,
        fired: &komo_runtime::cron::Fired,
        job: &komo_kernel::cron::CronJob,
        scheduled: bool,
    ) {
        self.app.automations().watch_cron_run(fired, job, scheduled);
    }

    /// 给配置里没写 `context_window` 的 completion 模型各起一次后台探测。
    pub fn spawn_window_probes(&self) {
        self.app.spawn_window_probes();
    }

    /// 热重载配置（委托给 [`komo_app::reload::reload`]）。
    pub async fn reload(
        &self,
    ) -> Result<komo_kernel::protocol::http::ConfigReloadResponse, komo_app::error::OperationError>
    {
        komo_app::reload::reload(&self.app).await
    }
}

impl std::fmt::Debug for GatewayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayState")
            .field("instance_id", &self.app.instance_id)
            .field("home", &self.app.home)
            .finish_non_exhaustive()
    }
}

/// 装配好的 [`App`]（`komo_app::boot` 的产出）加接入层资源。
pub struct Assembly {
    pub app: Arc<App>,
    pub token: String,
    pub push: Arc<crate::push::PushService>,
    pub telegram: Arc<crate::telegram::Telegram>,
}

impl GatewayState {
    /// 把 [`App`] 与接入层资源组成 [`GatewayState`]。
    ///
    /// `push` / `telegram` 要先于 `App` 造好（它们组成注入给 `App` 的 [`OperatorNotifier`]），
    /// 所以这里只收成品。
    pub fn assemble(parts: Assembly) -> Arc<GatewayState> {
        let Assembly {
            app,
            token,
            push,
            telegram,
        } = parts;
        Arc::new(GatewayState {
            app,
            token,
            telemetry: std::sync::OnceLock::new(),
            tailscale_bin: std::sync::OnceLock::new(),
            push,
            telegram,
        })
    }
}

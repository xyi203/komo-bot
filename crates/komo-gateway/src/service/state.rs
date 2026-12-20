//! Gateway 的进程状态：[`App`]（业务资源）+ 接入层资源（本机令牌、遥测、Web Push、Telegram）。
//!
//! 业务代码直接依赖 [`App`]；[`GatewayState`] 仅服务于 HTTP / Telegram / 进程启动与测试门面，
//! 并实现 `Deref<Target = App>` 减少过渡期非目标文件的改动。

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use komo_config::ConfigHolder;
use komo_kernel::traits::{Clock, GatewayError, LlmClient};
use komo_llm::EffortCapabilities;
use komo_store::Db;

pub(crate) use crate::app::build_stream;
use crate::app::notify::{Notifier, NotifyEvent};
pub use crate::app::{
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
    pub fn cron_scheduler(&self) -> komo_runtime::scheduler::CronScheduler {
        self.app.cron_scheduler()
    }

    /// 这一轮扫描投出去的每一次触发都找个人盯着。
    pub async fn watch_fired(&self, fired: &[komo_runtime::scheduler::Fired]) {
        self.app.watch_fired(fired).await;
    }

    /// 盯一次触发。
    pub fn watch_cron_run(
        &self,
        fired: &komo_runtime::scheduler::Fired,
        job: &komo_kernel::cron::CronJob,
        scheduled: bool,
    ) {
        self.app.watch_cron_run(fired, job, scheduled);
    }

    /// 给配置里没写 `context_window` 的 completion 模型各起一次后台探测。
    pub fn spawn_window_probes(&self) {
        self.app.spawn_window_probes();
    }

    /// 热重载配置（委托给 [`crate::app::reload::reload`]）。
    pub async fn reload(
        &self,
    ) -> Result<komo_kernel::protocol::http::ConfigReloadResponse, crate::app::error::OperationError>
    {
        crate::app::reload::reload(&self.app).await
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

/// 装配 Gateway 要的那几样外部东西。
pub struct Assembly {
    pub home: PathBuf,
    pub config: Arc<ConfigHolder>,
    pub caps: EffortCapabilities,
    pub db: Db,
    /// 新存储的核心。
    pub durable: Arc<crate::app::runtime::DurableCore>,
    pub clock: Arc<dyn Clock>,
    pub instance_id: String,
    pub token: String,
    /// 测试注入的模型后端；`None` = 按配置造。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// 测试注入的记忆后端；`None` = 按 `[memory.hindsight]` 造（没配就没有）。
    pub memory_backend: Option<Arc<dyn crate::app::memory::Backend>>,
    /// 共享 agent 目录（`~/.agents/skills`）按哪个家目录算；`None` = 当前用户的家目录。
    pub shared_home: Option<PathBuf>,
    pub tools: Vec<Arc<dyn komo_kernel::traits::Tool>>,
    /// codemode 的 worker（`docs/codemode.md`）；`None` = 没装配，`codemode` 也不在 `tools` 里。
    pub codemode: Option<komo_tools::codemode::Worker>,
    /// MCP 连接，后台连着；`tools` 里没有 MCP 工具，受理 Run 时才挂进来。
    pub mcp: Arc<komo_tools::mcp::McpHub>,
}

impl GatewayState {
    /// 先造接入层通知出口，再装配 [`App`]，最后组出 [`GatewayState`]。
    pub async fn assemble(parts: Assembly) -> Result<Arc<GatewayState>, GatewayError> {
        let Assembly {
            home,
            config,
            caps,
            db,
            durable,
            clock,
            instance_id,
            token,
            llm,
            memory_backend,
            shared_home,
            tools,
            codemode,
            mcp,
        } = parts;

        let push = Arc::new(crate::push::PushService::new(
            &home,
            db.clone(),
            Arc::clone(&config),
            Arc::clone(&clock),
        ));
        let telegram = Arc::new(crate::telegram::Telegram::from_config(
            &config,
            &home.join("runtime"),
        ));
        let notifier: Arc<dyn Notifier> = Arc::new(OperatorNotifier::new(
            Arc::clone(&push),
            Arc::clone(&telegram),
            Arc::clone(&config),
        ));

        let app = App::assemble(AppAssembly {
            home,
            config,
            caps,
            db,
            durable,
            clock,
            instance_id,
            llm,
            memory_backend,
            shared_home,
            tools,
            codemode,
            mcp,
            notifier,
        })
        .await?;

        Ok(Arc::new(GatewayState {
            app,
            token,
            telemetry: std::sync::OnceLock::new(),
            push,
            telegram,
        }))
    }
}

//! Gateway 进程本体：§8.7 的启动顺序，一步不换位。
//!
//! ```text
//! 读配置 → 取得实例锁 → 打开 aux.db 与 durable.db → 绑监听 → 写发现文件
//!        → 引擎恢复（订阅与看客先就位，再 `core.resume()`）
//!        → 起配置轮询 / Cron / 记忆领取 → 起 HTTP → 等停机信号
//!        → 引擎收尾 → 删发现文件 → 放锁
//! ```
//!
//! 存储只有一套（`docs/storage-durable.md`）：`durable.db`（harness 的 entry / task / submission）与
//! `aux.db`（cron / memory / 幂等键等辅助表；`deliveries` 表还在库里，不再读写）。业务那半（开库、装配、
//! 恢复、后台循环）在 [`komo_app::boot`]，次序的理由写在那里；这里只管接入层：实例锁、监听、发现文件、
//! Telegram 与 HTTP。

pub mod state;
pub mod units;

// W5 恢复故障注入验收（§14）要在集成测试里包一层故障账本，所以它也在 feature 后面。
#[cfg(test)]
mod app_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use komo_app::boot::{Boot, BootError, BootOptions};
use komo_app::config::{ConfigHolder, LoadOptions};
use komo_app::notify::Notifier;
use komo_kernel::traits::{Clock, LlmClient, Shutdown};

use crate::http::Api;
use crate::lock::{DiscoveryFile, GatewayDiscovery, InstanceLock, LockError, random_token};

use state::{Assembly, GatewayState, OperatorNotifier, SystemClock};

/// 停机时给手上的任务多少时间收尾（§8.7「给正在完成的工具短暂收尾时间」）。
const DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error(transparent)]
    Config(#[from] komo_app::config::ConfigError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("打不开数据库：{0}")]
    Store(String),
    #[error("监听 {addr} 失败：{message}")]
    Listen { addr: String, message: String },
    #[error("装配失败：{0}")]
    Assemble(String),
}

impl From<BootError> for ServiceError {
    fn from(error: BootError) -> Self {
        match error {
            BootError::Store(message) => ServiceError::Store(message),
            BootError::Assemble(message) => ServiceError::Assemble(message),
        }
    }
}

/// 起一台 Gateway 要的东西。
#[derive(Default)]
pub struct ServiceOptions {
    /// 数据目录；`None` = `KOMO_HOME`，再没有就是 `~/.komo`。
    pub home: Option<PathBuf>,
    /// 监听地址；`None` = 配置里的（默认 `127.0.0.1:7777`）。
    pub listen: Option<String>,
    /// 测试注入的模型后端。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// 测试注入的无状态模型后端（harness 的主模型）；`None` = 按配置造
    /// [`RoutingStream`](komo_llm::RoutingStream)。
    pub stream: Option<Arc<dyn komo_llm::ModelStream>>,
    /// 测试注入的记忆后端；`None` = 按 `[memory.hindsight]` 造。
    pub memory_backend: Option<Arc<dyn komo_app::memory::Backend>>,
    /// 共享 agent 目录（`~/.agents/skills`）按**哪个家目录**算；
    /// `None` = 当前用户的家目录（§5.6）。
    ///
    /// 它是注入的，不是现场读 `$HOME`：不然"提示里有哪些 skill"取决于跑这台进程的机器，
    /// 测试之间会互相污染（谁在 `~/.agents/skills` 里装过东西，别人的断言就变），多实例
    /// 部署也没法把共享面钉死。
    pub shared_home: Option<PathBuf>,
    /// bin 里 OTLP 导出层记结果的地方；`/healthz` 读它。`None` = 没接遥测。
    pub telemetry: Option<Arc<crate::telemetry::TelemetryStatus>>,
    /// 测试注入的 `komo-direct`；`None` = 与 `komo` 同目录的那个。
    pub direct_bin: Option<PathBuf>,
}

impl std::fmt::Debug for ServiceOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceOptions")
            .field("home", &self.home)
            .field("listen", &self.listen)
            .finish_non_exhaustive()
    }
}

/// 一台起着的 Gateway。
pub struct Running {
    pub state: Arc<GatewayState>,
    pub addr: SocketAddr,
    pub base_url: String,
    pub shutdown: Shutdown,
    easytier: Arc<crate::easytier::EasyTier>,
    discovery: DiscoveryFile,
    lock: InstanceLock,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Running")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl Running {
    /// 正常停机（§8.7）：**先停止接收新执行**，给手上的收尾时间，再删发现文件、放锁。
    pub async fn stop(self) {
        self.shutdown.cancel();
        tokio::join!(
            // 引擎收尾（先停监听进程组、封住受理、等 invocation 走完、关库）在 app 那边。
            komo_app::boot::close_durable(&self.state.durable, DRAIN),
            self.easytier.stop(),
        );
        self.discovery.remove();
        self.lock.release();
        tracing::info!("Gateway 已停止");
    }
}

/// 起一台，返回句柄（测试与 `run` 都用它）。
pub async fn start(options: ServiceOptions) -> Result<Running, ServiceError> {
    let starting = std::time::Instant::now();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let instance_id = komo_kernel::types::ids::uuid_v7_at(clock.now()).to_string();
    let token = random_token();
    let home = komo_app::config::resolve_home(options.home.as_deref()).map_err(|e| {
        komo_app::config::ConfigError::Io {
            path: options.home.clone().unwrap_or_default(),
            message: e.to_string(),
        }
    })?;

    // 先拿实例锁再跑 Phase 1 迁移，避免双进程同时备份/改写 `config.toml` 与 `bots/`。
    // 若 `config.toml` 还不存在，留到下面的 `ConfigHolder::load` 按缺文件报错，不在空目录建 `runtime/`。
    let pre_lock = if home.join("config.toml").is_file() {
        Some(InstanceLock::acquire(&home, &instance_id, clock.now())?)
    } else {
        None
    };
    let prepared_migration = match komo_app::config::prepare_bot_migration(&home, clock.now()) {
        // 装过好配置就早已迁过，这里只可能是文件写坏了，下面拿上一份好的顶上。
        Err(error) if komo_app::config::has_last_good(&home) => {
            tracing::warn!(%error, "没看要不要迁移旧配置");
            None
        }
        prepared => prepared?,
    };

    // 1. 读配置。校验不过的不装，用上一份好的（§3）；连那份也没有才起不来。
    let load = LoadOptions::at(&home);
    let config = Arc::new(ConfigHolder::start(&load)?);
    let snapshot = config.current();
    let home = config.home().to_path_buf();
    for issue in config.warnings() {
        tracing::warn!(key = %issue.key, message = %issue.message, "配置警告");
    }

    // 2. 取得实例锁。**拿不到就是有别的实例在跑**，不删仍有效的锁（§3）。
    let lock = match pre_lock {
        Some(lock) => lock,
        None => InstanceLock::acquire(&home, &instance_id, clock.now())?,
    };

    // 先占住端口再开库：启动的这几秒里进来的连接在系统的队列里等着，第 9 步起挨个应答，
    // 不会被拒绝（网页上就是「连不上」）。
    let listen = options
        .listen
        .unwrap_or_else(|| snapshot.start_only.listen.clone());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|error| ServiceError::Listen {
            addr: listen.clone(),
            message: error.to_string(),
        })?;

    // 3. 开库、造工具、开 `DurableCore`（`workspaces/` 目录、aux.db、durable.db 都在这一段）。
    let boot = Boot::open(BootOptions {
        home: home.clone(),
        config: Arc::clone(&config),
        clock: Arc::clone(&clock),
        instance_id: instance_id.clone(),
        #[cfg(any(test, feature = "test-support"))]
        scripted_tools: match options.stream.as_deref() {
            Some(stream) => komo_app::test_support::scripted_stream(stream),
            None => false,
        },
        stream: options.stream,
        llm: options.llm,
        memory_backend: options.memory_backend,
        shared_home: options.shared_home,
        prepared_migration,
    })
    .await?;

    // 4. 接入层的通知出口（要 `aux.db` 句柄，所以排在开库之后、装配 `App` 之前），再装配并做迁移收尾。
    let push = Arc::new(crate::push::PushService::new(
        &home,
        boot.db().clone(),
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
    let opened = starting.elapsed();
    let booted = boot.assemble(notifier).await?;
    let assembled = starting.elapsed();
    let state = GatewayState::assemble(Assembly {
        app: Arc::clone(&booted.app),
        token: token.clone(),
        push,
        telegram,
    });

    if let Some(telemetry) = options.telemetry {
        let _ = state.telemetry.set(telemetry);
    }
    if let Some(bin) = options.direct_bin {
        let _ = state.direct_bin.set(bin);
    }

    // 引擎恢复：订阅与看客先就位，再 `core.resume()`（次序见 `Booted::recover`）。
    let shutdown = Shutdown::new();
    let _ = booted.recover(&shutdown).await;
    let recovered = starting.elapsed();

    // 5. 发现文件里要写真实地址（端口 0 也在第 2 步绑出来了）。
    let addr = listener
        .local_addr()
        .map_err(|error| ServiceError::Listen {
            addr: listen.clone(),
            message: error.to_string(),
        })?;
    let base_url = format!("http://{addr}");
    state.app.desk.listening(addr);

    // 6. 写发现文件（客户端按它找到这台实例并核对身份，§3 第 1–2 步）。
    let discovery = DiscoveryFile::write(
        &home,
        &GatewayDiscovery {
            instance_id: instance_id.clone(),
            base_url: base_url.clone(),
            protocol_version: komo_kernel::protocol::PROTOCOL_VERSION,
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            pid: Some(std::process::id()),
            data_dir: Some(home.display().to_string()),
            token: Some(token.clone()),
            started_at: Some(state.started_at),
        },
    )?;

    // 7–8. aux.db 的首次写、主动看看定时同步、后台循环（`Booted::start_background`）。
    booted.start_background(&shutdown).await;
    // Telegram 备用入口的长轮询（接入层任务，没配就不起，`docs/telegram.md`）。
    crate::telegram::spawn(&state, &shutdown);

    // 9. HTTP。
    if snapshot.start_only.oidc.is_none() {
        tracing::warn!(
            "未配置登录（config.toml 的 [auth.oidc]）：只能用 `komo gateway start` 给的一次性链接登录"
        );
    }
    let api = Api::new(Arc::clone(&state), addr);
    let easytier = Arc::clone(&api.easytier);
    let web = Arc::clone(&api.web);
    tokio::spawn(async move { web.renderer.ready().await.is_some() });
    let app = crate::http::router(api);
    if snapshot.start_only.easytier
        && let Some(oidc) = &snapshot.start_only.oidc
    {
        easytier.start(&oidc.public_url, addr).await;
    }
    let serving = shutdown.clone();
    tokio::spawn(async move {
        let graceful = axum::serve(listener, app).with_graceful_shutdown(async move {
            while !serving.is_cancelled() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        });
        if let Err(error) = graceful.await {
            tracing::error!(%error, "HTTP 监听退出");
        }
    });

    let ready = starting.elapsed();
    for (stage, took) in [
        ("open", opened),
        ("assemble", assembled - opened),
        ("recover", recovered - assembled),
        ("ready", ready),
    ] {
        komo_app::telemetry::startup(stage, took);
    }
    // 从启动算起，各段走到哪一刻：重启慢了照着它找是哪一段。
    tracing::info!(
        %base_url,
        instance = %instance_id,
        opened_ms = opened.as_millis() as u64,
        assembled_ms = assembled.as_millis() as u64,
        recovered_ms = recovered.as_millis() as u64,
        ready_ms = ready.as_millis() as u64,
        "Gateway 就绪"
    );

    Ok(Running {
        state,
        addr,
        base_url,
        shutdown,
        easytier,
        discovery,
        lock,
    })
}

/// `komo gateway --foreground` 的主流程：起来，等停机信号，收尾。
pub async fn run(options: ServiceOptions) -> Result<(), ServiceError> {
    // 在起任何子进程之前：shell / 监听继承这个上限。
    match komo_tools::limits::raise_open_files() {
        Ok(raised) if raised.after > raised.before => {
            tracing::info!(
                before = raised.before,
                after = raised.after,
                "抬高了能开的文件数"
            )
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "抬不了能开的文件数，子进程沿用服务管理器给的上限"),
    }
    let running = start(options).await?;
    wait_for_signal().await;
    tracing::info!("收到停机信号");
    running.stop().await;
    Ok(())
}

#[cfg(unix)]
async fn wait_for_signal() {
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term) => term,
        Err(error) => {
            tracing::warn!(%error, "装不上 SIGTERM 处理器，只等 Ctrl-C");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

//! 配置热重载：三个入口，一个函数（§3）。
//!
//! 「文件 mtime 变化（每秒轮询一次，不引入 inotify 依赖）、`POST /v1/config/reload`、
//! `SIGHUP`」——三条路都落到 [`reload`]，流程固定：
//!
//! 1. 重新解析成**完整的**新快照并校验；任何错误 → 旧快照原样保留，错误写日志，
//!    重载命令返回该错误。**校验不过的配置永远不会被装上。**
//! 2. 校验通过 → 原子替换进程内唯一的 `Arc<ConfigSnapshot>`（`ConfigHolder::reload`）。
//! 3. 逐段比对，只重建变化了的东西：模型 /
//!    凭证变了就换掉 `LlmClient` 实例；`[mcp.servers]` 变了就增删那几台服务器（不等握手，
//!    `docs/mcp.md` §2.2）。
//! 4. 只在启动时生效的那一组键：照常完成其余部分，然后**明确报告**它们需要
//!    `komo gateway restart`。

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use komo_kernel::protocol::config::KeyPath;
use komo_kernel::protocol::http::{ConfigReloadResponse, ErrorCode, McpServerStatus};

use crate::App;
use crate::config::{ConfigError, ConfigReload};
use crate::error::{OperationError, OperationResult};

/// [`ConfigReload`] 的实现：握着 `Weak<App>`（`App` 自己持有它，不能握强引用成环）。
/// `App::assemble` 用 `Arc::new_cyclic` 接上；`App` 已经释放（停机中）时 [`ConfigReload::reload`] 报明确的错。
pub(crate) struct AppReloader {
    app: Weak<App>,
}

impl AppReloader {
    pub(crate) fn new(app: Weak<App>) -> Self {
        AppReloader { app }
    }
}

#[async_trait]
impl ConfigReload for AppReloader {
    async fn reload(&self) -> OperationResult<ConfigReloadResponse> {
        let app = self.app.upgrade().ok_or_else(|| {
            OperationError::new(ErrorCode::Internal, "Gateway 正在停止，配置没有重载")
        })?;
        reload(&app).await
    }
}

/// 每秒看一眼三个文件的 mtime。
pub const POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// 有人在外面改了文件：先把 `.env` 里新写的密钥收走，再重载。
pub async fn reload_from_disk(app: &Arc<App>) -> OperationResult<ConfigReloadResponse> {
    let _writing = app.config.edit_lock().lock().await;
    app.config.try_import_env();
    reload(app).await
}

/// 走一遍 §3 的四步（应用层入口）。
pub async fn reload(app: &Arc<App>) -> OperationResult<ConfigReloadResponse> {
    match app.config.reload() {
        Ok(report) => {
            app.vault.mask_service(&app.config.secrets());
            tracing::info!(
                changed = report.changed.len(),
                start_only = report.start_only.len(),
                "配置已重载"
            );
            let mcp = apply(app, &report.changed).await;
            announce_start_only(&report.start_only);
            Ok(ConfigReloadResponse {
                changed: report.changed,
                start_only: report.start_only,
                warnings: report.warnings,
                mcp,
            })
        }
        Err(error) => {
            tracing::error!(%error, "配置校验不过，继续用旧的那一份");
            Err(config_failure(error))
        }
    }
}

/// 第 3 步：按变化的键前缀重建。`mcp.*` 变了交回每台 MCP 服务器此刻的状态，否则是空的。
async fn apply(app: &Arc<App>, changed: &[KeyPath]) -> Vec<McpServerStatus> {
    let mcp = if changed
        .iter()
        .any(|key| key.as_str() == "mcp" || key.as_str().starts_with("mcp."))
    {
        app.reconcile_mcp()
    } else {
        Vec::new()
    };
    if changed.iter().any(|key| {
        let key = key.as_str();
        key.starts_with("model_catalog.")
            || key.starts_with("model.")
            || key.starts_with("credentials.")
    }) {
        app.rebuild_llm();
        app.spawn_window_probes();
    }
    app.refresh_skills_prompt();
    crate::automation::look_around::sync_jobs(app.automations()).await;
    mcp
}

/// 第 4 步：**不静默忽略，也不假装已生效**。
fn announce_start_only(start_only: &[KeyPath]) {
    if start_only.is_empty() {
        return;
    }
    let text = format!(
        "以下键需要 `komo gateway restart` 才生效：{}",
        start_only
            .iter()
            .map(KeyPath::as_str)
            .collect::<Vec<_>>()
            .join("、")
    );
    tracing::warn!(%text, "重载完成，但有键只在启动时生效");
}

/// 校验失败 → 422 `ConfigInvalid`，`keys` 带定位。
pub fn config_failure(error: ConfigError) -> OperationError {
    let keys = match &error {
        ConfigError::Invalid { issues } => issues.iter().map(|issue| issue.key.clone()).collect(),
        _ => Vec::new(),
    };
    OperationError::config_invalid(error.to_string(), keys)
}

/// 每秒一次的 mtime 轮询。**这是 §3 三个入口里的第一个。**
pub async fn watch(app: Arc<App>, shutdown: komo_kernel::traits::Shutdown) {
    loop {
        tokio::time::sleep(POLL).await;
        if shutdown.is_cancelled() {
            return;
        }
        if !app.config.changed_since() {
            continue;
        }
        tracing::info!("配置文件变了，重新解析");
        let _ = reload_from_disk(&app).await;
    }
}

/// `SIGHUP`——三个入口里的第二个（第三个是 `POST /v1/config/reload`）。
#[cfg(unix)]
pub async fn on_sighup(app: Arc<App>, shutdown: komo_kernel::traits::Shutdown) {
    let mut hup = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
        Ok(hup) => hup,
        Err(error) => {
            tracing::warn!(%error, "装不上 SIGHUP 处理器，热重载只剩轮询与命令两个入口");
            return;
        }
    };
    loop {
        hup.recv().await;
        if shutdown.is_cancelled() {
            return;
        }
        tracing::info!("收到 SIGHUP，重载配置");
        let _ = reload_from_disk(&app).await;
    }
}

#[cfg(not(unix))]
pub async fn on_sighup(_app: Arc<App>, _shutdown: komo_kernel::traits::Shutdown) {}

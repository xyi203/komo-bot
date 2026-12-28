//! [`Base`]：没有业务规则的共用资源（家目录、时钟、配置、库、存储核心、事件枢纽、各仓储、模型后端……）。
//!
//! 叶子模块。各业务子系统（`Chats`、`Workers`……）持有 `Arc<Base>` 而不是整个 `App`，所以下层不会因为
//! "要用一个时钟"就依赖到装配层。`DurableCore` 的槽也是 `Weak<Base>`（见 `durable`）。
//! 由 `App::assemble` 在 `Arc::new_cyclic` 里与各子系统一起造。

use std::path::PathBuf;
use std::sync::Arc;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::{Clock, CronRepo, GatewayError, SuggestionRepo};
use komo_kernel::types::model::ModelConfig;
use komo_llm::EffortCapabilities;
use komo_store::Db;

use crate::config::{ConfigHolder, ConfigReload};
use crate::error::{OperationError, OperationResult};
use crate::events::SharedHub;
use crate::item_manager::ItemManager;
use crate::llm::SwappableLlm;
use crate::notify::{Notifier, NotifyEvent};

pub struct Base {
    pub home: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub config: Arc<ConfigHolder>,
    pub caps: EffortCapabilities,
    /// `aux.db`（toasty 模型，只装 cron / memory / 幂等键这类辅助表，
    /// `docs/storage-durable-d5.md` §1）。
    pub db: Db,
    /// 新存储与 harness（`durable.db`）。
    pub durable: Arc<crate::durable::DurableCore>,
    /// 纯内存广播（每个 Session 一路 + 全局事件环）。
    pub hub: SharedHub,
    pub cron: Arc<dyn CronRepo>,
    pub suggestions: Arc<dyn SuggestionRepo>,
    /// bot 的文档（`SOUL.md`、`MEMORY.md`…，`docs/memory-redesign.md` §4）：库为准，缓存同步读。
    pub bot_docs: Arc<crate::bot_files::BotDocs>,
    /// 目标与领域（现在的 Item）：`/v1/matters`。
    pub items: Arc<ItemManager>,
    pub llm: Arc<SwappableLlm>,
    /// 给 Bot 用的密钥（`docs/vault.md`）。
    pub vault: Arc<crate::vault::Vault>,
    /// 纯业务通知出口（不含 URL、按钮、HTTP、Telegram、Push）。
    pub notifier: Arc<dyn Notifier>,
    /// 改完配置立刻重载的入口（`reload::AppReloader`，握着 `Weak<App>`）：业务层在装配层之下，
    /// 经它而不是 `crate::reload` 触发重载。
    pub reloader: Arc<dyn ConfigReload>,
    /// 模型请求的有界退避预算上限（§8.5）。
    pub max_retries: u32,
    /// 一段最多跑几轮模型（§6）；`None` = 不设。
    pub max_rounds: Option<u32>,
}

impl std::fmt::Debug for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Base")
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl Base {
    pub fn snapshot(&self) -> Arc<ConfigSnapshot> {
        self.config.current()
    }

    /// 新存储的核心（`durable.db` 上的 harness）。保留 `Result` 是为了不改全部调用点的 `?`。
    pub fn core(&self) -> Result<&Arc<crate::durable::DurableCore>, GatewayError> {
        Ok(&self.durable)
    }

    /// 一个 bot 的文档（读缓存、写库、写投影到它的 `{bot_dir}`）。
    pub fn bot_files(&self, bot: &str) -> crate::bot_files::BotFiles {
        crate::bot_files::BotFiles::new(
            Arc::clone(&self.bot_docs),
            bot,
            crate::bot_files::bot_dir_of(&self.snapshot(), bot),
        )
    }

    /// 共享记忆（「关于用户」，所有 bot 共用，`docs/memory-redesign.md` §3）。
    pub fn shared_files(&self) -> crate::bot_files::BotFiles {
        crate::bot_files::BotFiles::shared(
            Arc::clone(&self.bot_docs),
            crate::bot_files::shared_dir(&self.snapshot().start_only.data_dir),
        )
    }

    /// 发出一条纯业务通知（立即返回，渠道渲染与后台投递由注入的 [`Notifier`] 负责）。
    pub fn notify(&self, event: NotifyEvent) {
        self.notifier.notify(event);
    }

    /// 把外部提交的 completion alias 解析成一份完整配置。Session 与 Cron 共用这一条路。
    pub fn completion_model(&self, alias: &str) -> OperationResult<ModelConfig> {
        let snapshot = self.snapshot();
        snapshot
            .model_catalog
            .completion(alias.trim())
            .cloned()
            .ok_or_else(|| {
                let configured = snapshot
                    .model_catalog
                    .completions()
                    .map(|(alias, _)| alias)
                    .collect::<Vec<_>>()
                    .join(", ");
                OperationError::invalid(format!(
                    "未知 completion 模型 alias `{}`；可选值：{}",
                    alias.trim(),
                    configured
                ))
            })
    }
}

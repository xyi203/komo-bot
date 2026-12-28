//! `bash` 拿密钥的那一头：把工具层的 [`SecretSource`] 接到保险库和"谁能用"上。

use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::durable::ConversationId;
use komo_kernel::types::tool::ToolContext;
use komo_tools::vault::{Masker, SecretEnv, SecretSource};

use super::assemble::AppSlot;
use crate::App;
use crate::chat::agent_env::secrets;

pub struct VaultSource {
    slot: AppSlot,
}

impl VaultSource {
    pub fn new(slot: &AppSlot) -> Arc<dyn SecretSource> {
        Arc::new(Self {
            slot: Arc::clone(slot),
        })
    }

    fn app(&self) -> Option<Arc<App>> {
        self.slot.get()?.upgrade()
    }
}

#[async_trait]
impl SecretSource for VaultSource {
    async fn reveal(&self, ctx: &ToolContext, names: &[String]) -> Result<SecretEnv, String> {
        let app = self.app().ok_or("Komo 还没起好")?;
        // 工具上下文里的 `run` 就是 conversation id。
        let conversation = ctx
            .run
            .as_str()
            .parse()
            .map(ConversationId::new)
            .map_err(|_| "认不出是哪个会话在用密钥".to_owned())?;
        secrets::usable(&app.base, conversation)
            .await
            .map_err(|error| error.0.message)?
            .reveal(&app.base, names)
    }

    fn masker(&self) -> Arc<Masker> {
        self.app()
            .map(|app| app.base.vault.masker())
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "vault_tests.rs"]
mod tests;

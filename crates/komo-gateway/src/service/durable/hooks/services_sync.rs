//! 服务清单在会话中途变了（MCP 服务器加了、删了、改了说明）时的提示（[`AgentHooks::context_entries`]）。
//!
//! 系统提示里的 `services` 段钉在这个 head 开始时的那份（`sections.rs`），不为它打掉前缀缓存；
//! 每轮开始前拿此刻的清单与模型**最近看到的**那份比——这个 head 里补过就比最近补的那块，没补过
//! 才比系统段——不一样就追加一条 `komoOrigin = "host"` 的提示，带上现在的清单（同一份只补一次）。
//! 全新 head（还没展示过系统段）不补：`sections::build` 刚把现在的清单放进系统段。fork 任务沿用父的
//! 段，也不补。

use komo_agent::context::{
    SECTION_SERVICES, SERVICES_UPDATE_HEAD, services_section, services_update_block,
};
use komo_kernel::durable::{Content, HOST_ORIGIN_KEY, Message, UserMessage};
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::ContextRequest;
use komo_runtime::durable::harness::system::replay_sections;
use serde_json::Value;

use super::setup::Resolved;
use crate::service::state::GatewayState;

pub(crate) const SERVICES_SYNC_ENTRY_KIND: &str = "komo.services.sync";

pub(super) fn entries(
    state: &GatewayState,
    resolved: &Resolved,
    request: &ContextRequest<'_>,
) -> Vec<EntryDraft> {
    if resolved.is_fork() {
        return Vec::new();
    }
    let shown = replay_sections(&request.view.messages);
    if shown.is_empty() {
        return Vec::new();
    }
    let current = super::tools::services(state, resolved);
    let block = services_update_block(&current);
    let attached = request
        .view
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            Message::User(user) => match &user.content {
                Content::Text(text) if text.starts_with(SERVICES_UPDATE_HEAD) => Some(text),
                _ => None,
            },
            _ => None,
        });
    let changed = match attached {
        Some(text) => *text != block,
        None => {
            let pinned = shown
                .iter()
                .find(|(key, _)| key == SECTION_SERVICES)
                .map(|(_, text)| text.as_str());
            pinned != services_section(&current).as_deref()
        }
    };
    if !changed {
        return Vec::new();
    }
    let mut extra = serde_json::Map::new();
    extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
    vec![
        EntryDraft::new(SERVICES_SYNC_ENTRY_KIND).with_model(vec![Message::User(UserMessage {
            content: Content::Text(block),
            timestamp: request.now,
            extra,
        })]),
    ]
}

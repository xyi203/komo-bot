//! bot 改名之后告诉进行中的对话（[`AgentHooks::context_entries`]）。
//!
//! 名字写在 `base` 段里，钉在这个 head 开始时的那份，不为改名打掉前缀缓存（同 `services_sync`）：每轮开始前
//! 和模型最近看到的名字比——这个 head 里补过就比最近补的那块，没补过才比 `base`——不一样就追加一条。

use crate::App;
use crate::agent::context::{NAME_UPDATE_HEAD, SECTION_BASE, base_names, name_update_block};
use crate::chat::agent_env::Resolved;
use komo_kernel::durable::{Content, HOST_ORIGIN_KEY, Message, UserMessage};
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::ContextRequest;
use serde_json::Value;

const NAME_SYNC_ENTRY_KIND: &str = "komo.name.sync";

pub(super) fn entry(
    state: &App,
    resolved: &Resolved,
    request: &ContextRequest<'_>,
    shown: &[(String, String)],
) -> Option<EntryDraft> {
    let (_, base) = shown.iter().find(|(key, _)| key == SECTION_BASE)?;
    let name = super::sections::bot_name(state, resolved);
    let block = name_update_block(&name);
    let told = (request.view.messages.iter().rev()).find_map(|message| match message {
        Message::User(user) if user.host_origin() == Some("host") => match &user.content {
            Content::Text(text) if text.starts_with(NAME_UPDATE_HEAD) => Some(text),
            _ => None,
        },
        _ => None,
    });
    let known = told.map_or_else(|| base_names(base, &name), |text| *text == block);
    if known {
        return None;
    }
    let mut extra = serde_json::Map::new();
    extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
    let message = Message::User(UserMessage {
        content: Content::Text(block),
        timestamp: request.now,
        extra,
    });
    Some(EntryDraft::new(NAME_SYNC_ENTRY_KIND).with_model(vec![message]))
}

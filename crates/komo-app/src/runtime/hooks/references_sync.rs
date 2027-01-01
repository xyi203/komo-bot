//! 用户给这个 bot 的参考资料（`{bot_dir}/references/`）：告诉模型有哪些文件，正文它用到时自己读。
//!
//! 不进系统提示（那里一个 head 内钉住，中途传的看不到）：每轮开始前看上下文里最近一次列的跟现在
//! 是不是一样，不一样就追加一条 `komoOrigin = "host"` 的提示。压缩把它丢掉之后会再列一次。

use crate::App;
use crate::bot_files::own;
use crate::chat::agent_env::Resolved;
use komo_kernel::durable::{Content, HOST_ORIGIN_KEY, Message, UserMessage};
use komo_kernel::protocol::http::BotReference;
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::ContextRequest;
use serde_json::Value;

const ENTRY_KIND: &str = "komo.references.sync";

const HEAD: &str = "（用户给你的参考资料，以最近这份清单为准。）";

/// 最多列这么多个文件名。
const LISTED: usize = 100;

pub(super) fn entries(
    state: &App,
    resolved: &Resolved,
    request: &ContextRequest<'_>,
) -> Vec<EntryDraft> {
    let bot_dir = state.bot_files(&resolved.agent_id).dir().to_path_buf();
    let files = own::references(&bot_dir);
    let last = request
        .view
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            Message::User(user) => match &user.content {
                Content::Text(text) if text.starts_with(HEAD) => Some(text),
                _ => None,
            },
            _ => None,
        });
    if last.is_none() && files.is_empty() {
        return Vec::new();
    }
    let block = block(&own::references_dir(&bot_dir), &files);
    if last == Some(&block) {
        return Vec::new();
    }
    let mut extra = serde_json::Map::new();
    extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
    vec![
        EntryDraft::new(ENTRY_KIND).with_model(vec![Message::User(UserMessage {
            content: Content::Text(block),
            timestamp: request.now,
            extra,
        })]),
    ]
}

fn block(dir: &std::path::Path, files: &[BotReference]) -> String {
    if files.is_empty() {
        return format!("{HEAD}\n\n现在一份都没有了。");
    }
    let mut lines: Vec<String> = files
        .iter()
        .take(LISTED)
        .map(|file| format!("- {}（{} 字节）", file.name, file.size))
        .collect();
    if files.len() > LISTED {
        lines.push(format!("（另有 {} 个，用 ls 看）", files.len() - LISTED));
    }
    format!(
        "{HEAD}\n\n都在 {} 里，只读。跟手上的事有关时先读再答，无关就不用提：\n{}",
        dir.display(),
        lines.join("\n")
    )
}

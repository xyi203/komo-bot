//! 用户给一条消息点表情，或收回。复用 [`say_in`](DurableCore::say_in)：落一条不启动 Run 的记录，bot 下一轮读得到。
//! 事件流里是一条 `LineReply`，首行 `[表情 👍 · evt-12]` / `[收回表情 👍 · evt-12]`，网页据此画在那条消息上。

use komo_kernel::protocol::http::ReactRequest;
use serde_json::json;

use super::super::sessions::SessionError;
use super::say::{Say, SaySource};
use crate::durable::DurableCore;

const QUOTE_CHARS: usize = 120;

impl DurableCore {
    pub async fn react(&self, session: &str, request: ReactRequest) -> Result<(), SessionError> {
        let ReactRequest {
            request_key,
            event,
            emoji,
            on,
            mine,
            quote,
        } = request;
        let digits = event.strip_prefix("evt-").unwrap_or_default();
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(SessionError::Invalid(format!("`{event}` 不是一条消息")));
        }
        // 一个表情可以由好几个码点拼成；字母、标点和空白都不是表情
        if emoji.is_empty()
            || emoji.chars().count() > 12
            || emoji.chars().any(|c| c.is_ascii() || c.is_whitespace())
        {
            return Err(SessionError::Invalid("只能是一个表情".into()));
        }
        let line = quote.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut quote: String = line.chars().take(QUOTE_CHARS).collect();
        if quote.len() < line.len() {
            quote.push('…');
        }
        let whose = if mine { "用户自己" } else { "你" };
        let (head, note) = if on {
            (
                "表情",
                format!(
                    "（用户给{whose}说的「{quote}」点了 {emoji}。不用专门回应，有用时照着调整就行。）"
                ),
            )
        } else {
            (
                "收回表情",
                format!("（用户收回了给{whose}说的「{quote}」点的 {emoji}。）"),
            )
        };
        self.say_in(
            session,
            Say {
                text: format!("[{head} {emoji} · {event}]"),
                model_note: Some(note),
                source: SaySource::Reaction,
                key: format!("reaction:{request_key}"),
                data: json!({}),
            },
        )
        .await?;
        Ok(())
    }
}

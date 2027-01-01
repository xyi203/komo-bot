//! 对话记录 → 这一轮要交给 agent 的话。全是纯函数。
//!
//! agent 自己存着它参与过的那部分，所以平时只说新的；它没参与的（换模型之前的、别的模型在中间答的）补成
//! 一段记录。会话编号就在上一轮调用的结果里，不另存一份。

use std::path::Path;

use komo_kernel::durable::{
    AssistantMessage, Content, ContentBlock, Message, ToolResultMessage, UserMessage,
};
use serde_json::Value;

use super::{INTERRUPTED, NOT_STARTED, TURN_TOOL};

/// 补给它的旧对话最多这么多字符，超了留最近的。
const HISTORY_CHARS: usize = 40_000;
/// 旧对话里一次工具结果最多这么多字符。
const RESULT_CHARS: usize = 500;
/// 中断之后告诉用户它最后在做的几步。
const LAST_STEPS: usize = 5;

/// 这一轮交给它的。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Brief {
    /// 接着哪个会话；`None` = 开新的。
    pub session: Option<String>,
    /// 接着说时的话。
    pub prompt: String,
    /// 开新会话时的话：带上之前的对话。
    pub opening: String,
}

fn last_turn(messages: &[Message]) -> Option<(usize, &ToolResultMessage)> {
    let mut turns = messages.iter().enumerate().rev();
    turns.find_map(|(index, message)| match message {
        Message::ToolResult(result) if result.tool_name == TURN_TOOL => Some((index, result)),
        _ => None,
    })
}

/// 上一轮之后有没有人说话（宿主附上的提示不算）。
pub(super) fn has_input(messages: &[Message]) -> bool {
    let since = last_turn(messages).map_or(0, |(index, _)| index + 1);
    let mut since = messages[since..].iter();
    since.any(|message| message.is_user() && !message.is_host_injected())
}

/// 上一轮的结果还没说给用户：要说的话。用户自己叫停的没有要说的。
pub(super) fn unspoken(messages: &[Message], agent: &str) -> Option<String> {
    let (index, result) = last_turn(messages)?;
    let spoken = |message: &Message| matches!(message, Message::Assistant(_));
    if messages[index + 1..].iter().any(spoken) {
        return None;
    }
    let details = result.details.as_ref();
    if let Some(text) = details.and_then(|details| details["text"].as_str()) {
        return Some(text.to_owned());
    }
    let content = blocks_text(&result.content);
    if details.is_some_and(|details| details["kind"] == "interrupted") {
        return Some(interrupted(agent, &content));
    }
    (!has_input(messages)).then_some(content)
}

fn interrupted(agent: &str, output: &str) -> String {
    let steps: Vec<&str> = (output.lines())
        .filter(|line| line.starts_with("· "))
        .collect();
    let last = &steps[steps.len().saturating_sub(LAST_STEPS)..];
    let done = if last.is_empty() {
        String::new()
    } else {
        format!("\n\n断之前它在做：\n{}", last.join("\n"))
    };
    format!(
        "Komo 中途重启了，{agent} 这一轮断在半路，可能已经做了一部分；没有自动重做。{done}\n\n要它接着做，说一声「继续」就行。"
    )
}

/// `messages` 是发起这一轮之前的全部记录。
pub(super) fn brief(
    messages: &[Message],
    agent: &str,
    cwd: &Path,
    session_root: Option<&Path>,
) -> Brief {
    let other = |message: &Message| !message.is_user() && !message.is_system();
    let fresh = messages
        .iter()
        .rposition(other)
        .map_or(0, |index| index + 1);
    let (before, new) = messages.split_at(fresh);
    let asked = inputs(new, session_root);

    let history = history(before, session_root);
    let opening = if history.is_empty() {
        asked.clone()
    } else {
        format!(
            "<earlier_conversation>\n你接手之前这段对话里说过的（「你」是当时的你，可能由别的模型来答）：\n\n{history}\n</earlier_conversation>\n\n{asked}"
        )
    };

    let Some(Left { at, session, cut }) = left_off(before, agent, cwd) else {
        return Brief {
            session: None,
            prompt: opening.clone(),
            opening,
        };
    };
    let mut prompt = String::new();
    // 那一轮说出来的话它自己知道；再往后的它没参与。
    let mut missed = &before[at + 1..];
    if let Some(answer) = missed.iter().position(other)
        && matches!(&missed[answer], Message::Assistant(said) if said.tool_calls().next().is_none())
    {
        missed = &missed[answer + 1..];
    }
    let missed = self::history(missed, session_root);
    if !missed.is_empty() {
        prompt.push_str(&format!(
            "<missed_conversation>\n你不在的时候这段对话里说过的：\n\n{missed}\n</missed_conversation>\n\n"
        ));
    }
    if cut {
        prompt
            .push_str("（上一轮没做完就断了：用户叫停的，或者 Komo 重启了。先看看做到哪了。）\n\n");
    }
    prompt.push_str(&asked);
    Brief {
        session: Some(session),
        prompt,
        opening,
    }
}

/// 这个 agent 上次停在哪。
struct Left {
    /// 那一轮的结果在记录里的位置。
    at: usize,
    session: String,
    /// 没做完就断了。
    cut: bool,
}

/// 它在这个目录里真正做过的最近一轮；没起来的那几轮不算，它们的话它没听到。
fn left_off(messages: &[Message], agent: &str, cwd: &Path) -> Option<Left> {
    let marker = format!("[{agent} 会话 ");
    let mut turns = messages.iter().enumerate().rev();
    turns.find_map(|(at, message)| {
        let Message::ToolResult(result) = message else {
            return None;
        };
        if result.tool_name != TURN_TOOL {
            return None;
        }
        let details = result.details.as_ref();
        if let Some(stop) = details.and_then(|details| details["stop"].as_str()) {
            let details = details?;
            let same = details["agent"] == agent && details["cwd"].as_str() == cwd.to_str();
            let session = details["session"].as_str()?;
            return (same && stop != NOT_STARTED).then(|| Left {
                at,
                session: session.to_owned(),
                cut: stop == INTERRUPTED,
            });
        }
        // 中断的没有结构化结果，编号在它输出的第一行。
        let output = blocks_text(&result.content);
        let (_, rest) = output.split_once(&marker)?;
        let (session, _) = rest.split_once(']')?;
        Some(Left {
            at,
            session: session.to_owned(),
            cut: true,
        })
    })
}

/// 新说的话，宿主附上的（事项、记忆改动）也带上；给模型看的用量和笔记提醒不带。
fn inputs(messages: &[Message], session_root: Option<&Path>) -> String {
    let texts = messages.iter().filter_map(|message| match message {
        Message::User(user) => user_text(user, session_root),
        _ => None,
    });
    let text = texts.collect::<Vec<_>>().join("\n\n");
    if text.is_empty() {
        "继续。".into()
    } else {
        text
    }
}

fn user_text(user: &UserMessage, session_root: Option<&Path>) -> Option<String> {
    let text = match &user.content {
        Content::Text(text) => text.clone(),
        Content::Blocks(blocks) => {
            let shown = blocks.iter().filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.clone()),
                ContentBlock::Image { extra } => {
                    let path = extra.get("path").and_then(Value::as_str)?;
                    let path = session_root.map_or_else(|| path.into(), |root| root.join(path));
                    Some(format!("[图片：{}]", path.display()))
                }
                _ => None,
            });
            shown.collect::<Vec<_>>().join("\n")
        }
    };
    let text = text.trim();
    let noise = user.host_origin().is_some() && text.starts_with("[komo]");
    (!text.is_empty() && !noise).then(|| text.to_owned())
}

fn blocks_text(blocks: &[ContentBlock]) -> String {
    let texts = blocks.iter().filter_map(|block| match block {
        ContentBlock::Text { text, .. } => Some(text.as_str()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

/// 写成一段记录。宿主附上的是说给当时那个模型的，不带。
fn history(messages: &[Message], session_root: Option<&Path>) -> String {
    let lines = messages.iter().filter_map(|message| match message {
        Message::User(user) if user.host_origin().is_none() => {
            user_text(user, session_root).map(|text| format!("用户：{text}"))
        }
        Message::Assistant(said) => {
            let text = said_text(said);
            (!text.is_empty()).then(|| format!("你：{text}"))
        }
        // agent 那一轮的结果就是它后面说的那句话。
        Message::ToolResult(result) if result.tool_name != TURN_TOOL => {
            let text = blocks_text(&result.content);
            let cut: String = text.chars().take(RESULT_CHARS).collect();
            let more = if cut.len() < text.len() { "…" } else { "" };
            Some(format!("（结果：{cut}{more}）"))
        }
        _ => None,
    });
    let text = lines.collect::<Vec<_>>().join("\n\n");
    let over = text.chars().count().saturating_sub(HISTORY_CHARS);
    if over == 0 {
        return text;
    }
    let kept: String = text.chars().skip(over).collect();
    format!("（更早的 {over} 个字略去，要用就查记忆）\n…{kept}")
}

fn said_text(said: &AssistantMessage) -> String {
    let parts = said.content.iter().filter_map(|block| match block {
        ContentBlock::Text { text, .. } => Some(text.trim().to_owned()),
        ContentBlock::ToolCall {
            name, arguments, ..
        } if name != TURN_TOOL => {
            let about = arguments["description"].as_str().unwrap_or_default();
            Some(format!("（用了 {name}：{about}）"))
        }
        _ => None,
    });
    let parts: Vec<String> = parts.filter(|part| !part.is_empty()).collect();
    parts.join("\n")
}

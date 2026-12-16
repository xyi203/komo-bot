//! `komo bot send|reply|inbox|list`：bot 之间发消息（`docs/redesign-bots.md` §3）。正文从 stdin 读。

use clap::Subcommand;
use komo_client::KomoClient;
use komo_kernel::protocol::http::{BotMessageKind, BotReplyRequest, BotSendRequest};
use serde_json::json;

use crate::commands::Outcome;
use crate::orchestrate::{Identity, read_prompt};

#[derive(Subcommand)]
pub enum BotCommand {
    /// 给别的 bot 发一条消息，正文从 stdin 读。question 问一句、等它答复（答复会唤醒你）；handoff 把一件事交给它
    /// （带 --item 时负责人改成它）；status 只是告知，不唤醒它。
    Send {
        /// 收件 bot 的名字或 id（komo bot list 看有哪些）。
        to: String,
        /// question / handoff / status。
        #[arg(long = "type", value_parser = ["question", "handoff", "status"])]
        kind: String,
        /// 关联的事项 id。
        #[arg(long)]
        item: Option<String>,
        /// 一行主题。
        #[arg(long)]
        subject: Option<String>,
        /// 同一轮里同样的内容再发一次（默认按内容判重）。
        #[arg(long)]
        again: bool,
    },
    /// 答复发给你的 question / handoff（会唤醒发件方），正文从 stdin 读。
    Reply {
        /// 消息 id（唤醒抬头里的 m…）。
        id: String,
        #[arg(long)]
        again: bool,
    },
    /// 你这个 bot 最近的往来（收的与发的），新的在前。
    Inbox {
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 有哪些 bot、各管什么、收不收消息。
    List,
}

/// 只能在 Run 里跑的（发、答、看收件箱）。
pub fn needs_run(command: &BotCommand) -> bool {
    !matches!(command, BotCommand::List)
}

fn kind_of(raw: &str) -> Result<BotMessageKind, String> {
    match raw {
        "question" => Ok(BotMessageKind::Question),
        "handoff" => Ok(BotMessageKind::Handoff),
        "status" => Ok(BotMessageKind::Status),
        other => Err(format!(
            "--type {other} 看不懂：只支持 question、handoff、status"
        )),
    }
}

fn render(reply: &komo_kernel::protocol::http::CommandReply) -> String {
    match &reply.handle {
        Some(handle) => format!("{}\nhandle={handle}", reply.text),
        None => reply.text.clone(),
    }
}

pub async fn bot(client: &KomoClient, command: BotCommand) -> Outcome {
    match command {
        BotCommand::Send {
            to,
            kind,
            item,
            subject,
            again,
        } => {
            let who = Identity::require("komo bot send")?;
            let kind = kind_of(&kind)?;
            let body = read_prompt("bot send")?;
            let request_key = who.key(
                &json!({ "to": to, "kind": kind, "item": item, "subject": subject, "body": body }),
                again,
            )?;
            let reply = client
                .bot_send(&BotSendRequest {
                    caller: who.caller(),
                    request_key,
                    to,
                    kind,
                    item,
                    subject,
                    body,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        BotCommand::Reply { id, again } => {
            let who = Identity::require("komo bot reply")?;
            let body = read_prompt("bot reply")?;
            let request_key = who.key(&json!({ "reply": id, "body": body }), again)?;
            let reply = client
                .bot_reply(
                    &id,
                    &BotReplyRequest {
                        caller: who.caller(),
                        request_key,
                        body,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        BotCommand::Inbox { limit } => {
            let who = Identity::require("komo bot inbox")?;
            let caller = who.caller();
            let response = client
                .bot_inbox(caller.session.as_str(), caller.run.as_str(), limit)
                .await
                .map_err(|e| e.to_string())?;
            if response.messages.is_empty() {
                return Ok("还没有和别的 bot 来往过".to_owned());
            }
            let lines: Vec<String> = response
                .messages
                .iter()
                .map(|m| {
                    let what = m.subject.clone().unwrap_or_else(|| one_line(&m.body, 60));
                    let state = match (&m.reply, m.kind) {
                        (Some(reply), _) => format!("  答复：{}", one_line(&reply.body, 60)),
                        (None, BotMessageKind::Question | BotMessageKind::Handoff) => {
                            "  （还没答复）".to_owned()
                        }
                        _ => String::new(),
                    };
                    format!(
                        "{}  {}  {} → {}  {}{}",
                        m.id,
                        m.kind.label(),
                        m.from_name,
                        m.to_name,
                        what,
                        state
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        BotCommand::List => {
            let who = Identity::from_env().map(|me| me.caller());
            let response = client
                .bot_peers(who.as_ref().map(|c| (c.session.as_str(), c.run.as_str())))
                .await
                .map_err(|e| e.to_string())?;
            let lines: Vec<String> = response
                .bots
                .iter()
                .map(|b| {
                    let mut line = format!("{}（{}）", b.name, b.id);
                    if b.me {
                        line.push_str(" ← 你");
                    }
                    if !b.card.is_empty() {
                        line.push_str(&format!("：{}", b.card));
                    }
                    if !b.accepts {
                        line.push_str("（不接受其他 bot 的消息）");
                    }
                    line
                })
                .collect();
            Ok(lines.join("\n"))
        }
    }
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

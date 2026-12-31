//! `tools.context`：任务笔记、精简自己的上下文，看有哪些密钥能用，以及连接应用、发出允许直接发的邮件。

use async_trait::async_trait;
use komo_kernel::durable::context_edit::{EditOp, EditRequest, render_listing};
use komo_kernel::protocol::http::{CommandReply, WorkingMemory, WorkingRequest, WorkingUpdate};
use serde::{Deserialize, Serialize};

use super::{Action, Call, Effect, render, text};
use crate::chat::agent_env::secrets;
use crate::error::{OperationError, OperationResult};
use crate::runtime::guard;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Context {
    Notes {
        #[serde(default)]
        write: Option<WorkingMemory>,
        #[serde(default)]
        clear: bool,
    },
    Show {
        #[serde(default)]
        from: Option<u64>,
    },
    Edit {
        from: u64,
        #[serde(default)]
        to: Option<u64>,
        #[serde(default)]
        summary: Option<String>,
    },
    Secrets,
    Connect {
        app: String,
    },
    SendMail {
        card: String,
    },
}

#[async_trait]
impl Action for Context {
    const NAME: &'static str = "context";
    const DESCRIPTION: &'static str = "你这次对话的上下文。\n\
        - notes {}：读任务笔记；{ write: { goal, constraints, facts, decisions, todo, next } } 整份覆盖，最多 4096 字节；{ clear: true } 换任务时清空\n\
        - show { from? }：列出能精简的条目，每条有编号\n\
        - edit { from, to?, summary? }：删掉编号 from 到 to 的条目，给了 summary 就换成这段摘要；下一轮生效\n\
        - secrets {}：你能用的保险库密钥的名字\n\
        - connect { app }：应用没连接时，给用户一张「连接」卡片\n\
        - send_mail { card }：发出你写的草稿，只在结果里说可以这样发时用";

    fn parameters() -> serde_json::Value {
        let lines = |what: &str| serde_json::json!({ "type": "array", "items": { "type": "string" }, "description": what });
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["notes", "show", "edit", "secrets", "connect", "send_mail"] },
                "write": {
                    "type": "object",
                    "description": "整份笔记",
                    "properties": {
                        "goal": { "type": "string" },
                        "constraints": lines("约束"),
                        "facts": {
                            "type": "array",
                            "description": "已验证的事实，只能逐字引用这个会话里成功的工具结果；entry 是 show 里的编号",
                            "items": {
                                "type": "object",
                                "properties": { "entry": { "type": "integer" }, "quote": { "type": "string" } },
                                "required": ["entry", "quote"]
                            }
                        },
                        "decisions": lines("已定的事"),
                        "todo": lines("还没做的"),
                        "next": { "type": "string", "description": "下一步" }
                    },
                    "required": ["goal"]
                },
                "clear": { "type": "boolean" },
                "from": { "type": "integer", "description": "起始编号，来自 show" },
                "to": { "type": "integer", "description": "结束编号（含）；省略就只动 from 这一条" },
                "summary": { "type": "string", "description": "写清之后还要用的事实" },
                "app": { "type": "string", "description": "应用的名字，如 gmail" },
                "card": { "type": "string", "description": "邮件卡片的编号，如 c12" }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> Effect {
        match self {
            Context::Notes {
                write: None,
                clear: false,
            }
            | Context::Show { .. }
            | Context::Secrets => Effect::Read,
            Context::Notes { .. }
            | Context::Edit { .. }
            | Context::Connect { .. }
            | Context::SendMail { .. } => Effect::Write,
        }
    }

    async fn run(self, call: &Call) -> OperationResult<CommandReply> {
        let core = call.app.core()?;
        let session = call.who.session.as_str();
        Ok(match self {
            Context::Notes {
                write: Some(_),
                clear: true,
            } => return Err(OperationError::invalid("write 和 clear 只能给一个")),
            Context::Notes { write, clear } if write.is_some() || clear => {
                let request = WorkingRequest {
                    caller: call.who.clone(),
                    update: match write {
                        Some(memory) => WorkingUpdate::Write { memory },
                        None => WorkingUpdate::Clear,
                    },
                };
                core.update_working(request).await?;
                text("任务笔记已更新")
            }
            Context::Notes { .. } => match core.working(session).await? {
                Some(notes) => text(serde_json::to_string(&notes).unwrap_or_default()),
                None => text("还没有任务笔记"),
            },
            Context::Show { from } => {
                text(render_listing(&core.context_listing(session).await?, from))
            }
            Context::Edit { from, to, summary } => {
                let edit = EditRequest {
                    op: match summary {
                        Some(summary) => EditOp::Replace { summary },
                        None => EditOp::Drop,
                    },
                    from,
                    to: to.unwrap_or(from),
                };
                text(core.register_context_edit(session, edit).await?.message)
            }
            Context::Connect { app } => {
                text(call.app.cards().connect(&call.who.session, &app).await?)
            }
            Context::SendMail { card } => {
                guard::refuse_read_only(&call.ctx, "发邮件")?;
                let cards = call.app.cards();
                text(cards.send_known(&call.who.session, &card).await?)
            }
            Context::Secrets => {
                let usable = secrets::list(&call.app.base, Some(&call.who.session)).await?;
                text(render::secrets(&usable))
            }
        })
    }
}

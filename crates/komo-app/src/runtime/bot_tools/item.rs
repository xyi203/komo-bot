//! `tools.item`：答应用户要做的事——状态、完成标准、向用户提问；以及「主动看看」时提的建议。

use async_trait::async_trait;
use komo_kernel::protocol::http::{
    CommandReply, ItemActionRequest, ItemAddRequest, ItemAskRequest, ItemListQuery, ItemNoteReply,
    ItemNoteRequest, ItemShowQuery, SuggestionAddRequest,
};
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::{ItemLink, ItemStatus, ItemVerb};
use serde::{Deserialize, Serialize};

use super::{Action, Call, Effect, render, text};
use crate::bot::bot_messages;
use crate::error::{OperationError, OperationResult};
use crate::idempotency::Idempotency;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Item {
    List {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        all: bool,
    },
    Add {
        title: String,
        #[serde(default)]
        done_means: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        status: Option<ItemStatus>,
        #[serde(default)]
        assignee: Option<String>,
    },
    Update(Box<Update>),
    Comment {
        id: String,
        text: String,
        #[serde(default)]
        again: bool,
    },
    Ask {
        id: String,
        question: String,
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        recommend: Option<String>,
        #[serde(default)]
        secret: Option<String>,
        #[serde(default)]
        replace: Option<String>,
    },
    Suggest {
        title: String,
        why: String,
        ask: String,
        #[serde(default)]
        link: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        again: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    done_means: Option<String>,
    #[serde(default)]
    status: Option<ItemStatus>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    checked: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    unlink: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    revision: Option<u32>,
}

/// `#k3x9qa` 是任务短号，带 `://` 的是网址，其余当文件路径。
fn link_of(raw: &str) -> OperationResult<ItemLink> {
    let raw = raw.trim();
    let link = if let Some(handle) = raw.strip_prefix('#') {
        ItemLink::Worker {
            handle: handle.to_owned(),
        }
    } else if raw.contains("://") {
        ItemLink::Url { url: raw.into() }
    } else {
        ItemLink::File { path: raw.into() }
    };
    link.check_shape().map_err(OperationError::invalid)?;
    Ok(link)
}

fn noted(reply: ItemNoteReply) -> CommandReply {
    CommandReply {
        text: reply.text,
        handle: Some(reply.note.id),
    }
}

#[async_trait]
impl Action for Item {
    const NAME: &'static str = "item";
    const DESCRIPTION: &'static str = "你答应用户要做的事（事项）：状态、完成标准、向用户提问。\n\
        - list { all? }：清单；{ id } 看一条的详情\n\
        - add { title, done_means?, description?, status?, assignee? }\n\
        - update { id, … }：改内容或状态。status 为 waiting 要带 note 写等什么；done 要对着完成标准核对，这一轮没有用户的话时带 checked；canceled 取消；给已结案的改状态就是重开\n\
        - comment { id, text }：记一条评论\n\
        - ask { id, question, options }：问用户一个问题，答复会唤醒你，问完这一轮就可以结束；要密钥时给 secret，不给 options\n\
        - suggest { title, why, ask }：提一条建议，只在「主动看看」里用";

    fn parameters() -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "add", "update", "comment", "ask", "suggest"] },
                "id": { "type": "string", "description": "事项 ID" },
                "all": { "type": "boolean", "description": "带上已完成、已取消的" },
                "title": { "type": "string", "description": "一句能独立看懂的话，不超过 80 字" },
                "description": { "type": "string", "description": "说明；update 时给空串清空" },
                "done_means": { "type": "string", "description": "完成标准：怎样算做完" },
                "status": { "type": "string", "enum": ["planned", "in_progress", "waiting", "done", "canceled"] },
                "note": { "type": "string", "description": "status 为 waiting 时必填：在等什么" },
                "checked": { "type": "string", "description": "对着完成标准核对了什么，如「推到 main，CI 通过」" },
                "force": { "type": "boolean", "description": "还有任务在为它跑时，确认仍要完成" },
                "link": { "type": "string", "description": "挂一个关联资源：#任务短号、网址或文件路径" },
                "unlink": { "type": "string", "description": "摘掉一个关联资源，写法同 link" },
                "assignee": { "type": "string", "description": "负责人：bot 的名字或 id，或 user。转给 bot 会唤醒它" },
                "revision": { "type": "integer", "description": "预期版本，不符就报冲突" },
                "text": { "type": "string", "description": "评论正文" },
                "question": { "type": "string", "description": "一行问题" },
                "options": { "type": "array", "items": { "type": "string" }, "description": "2–5 个选项" },
                "recommend": { "type": "string", "description": "推荐项：某个选项的原文" },
                "secret": { "type": "string", "description": "要的密钥在保险库里的名字，如 GITHUB_TOKEN；用户在网页上直接存，你拿不到值" },
                "replace": { "type": "string", "description": "撤掉这条还没答的问题（如 q1），换成这一条" },
                "why": { "type": "string", "description": "建议：为什么是现在，一句话" },
                "ask": { "type": "string", "description": "建议：用户采纳时会发给你的那句话，用用户的口吻" },
                "again": { "type": "boolean", "description": "同样的内容真的要再来一次" }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> Effect {
        match self {
            Item::List { .. } => Effect::Read,
            Item::Comment { .. } | Item::Ask { .. } | Item::Suggest { .. } => Effect::Keyed,
            Item::Add { .. } | Item::Update(_) => Effect::Write,
        }
    }

    fn in_look_around(&self) -> bool {
        matches!(self, Item::List { .. } | Item::Suggest { .. })
    }

    async fn run(self, call: &Call) -> OperationResult<CommandReply> {
        let items = call.app.item_ops();
        let session = Some(call.who.session.clone());
        let run = Some(call.who.run.clone());
        let request_key = Some(call.key.clone());
        Ok(match self {
            Item::List { id: None, all } => {
                let query = ItemListQuery { all, session };
                text(render::item_list(&items.list(query).await?))
            }
            Item::List { id: Some(id), .. } => {
                let query = ItemShowQuery { session };
                let detail = items.show(ItemId::from_raw(id), query).await?;
                text(render::item_show(&detail))
            }
            Item::Add {
                title,
                done_means,
                description,
                status,
                assignee,
            } => {
                let request = ItemAddRequest {
                    title,
                    done_means,
                    description,
                    status,
                    assignee,
                    session,
                    run,
                    request_key: None,
                };
                let detail = items.add(&Idempotency::new(), request).await?;
                CommandReply {
                    text: render::item_line(&detail.item),
                    handle: Some(detail.item.id.to_string()),
                }
            }
            Item::Update(update) => update.run(call).await?,
            Item::Comment { id, text: body, .. } => {
                let request = ItemNoteRequest {
                    body,
                    session,
                    run,
                    request_key,
                };
                noted(items.note(ItemId::from_raw(id), request).await?)
            }
            Item::Ask {
                id,
                question,
                options,
                recommend,
                secret,
                replace,
            } => {
                let request = ItemAskRequest {
                    question,
                    options,
                    recommend,
                    secret,
                    replace,
                    session,
                    run,
                    request_key,
                };
                noted(items.ask(ItemId::from_raw(id), request).await?)
            }
            Item::Suggest {
                title,
                why,
                ask,
                link,
                id,
                ..
            } => {
                let request = SuggestionAddRequest {
                    caller: call.who.clone(),
                    request_key: call.key.clone(),
                    title,
                    why,
                    ask,
                    link,
                    item: id,
                };
                call.app.bots().add_suggestion(request).await?
            }
        })
    }
}

impl Update {
    async fn run(self, call: &Call) -> OperationResult<CommandReply> {
        let items = call.app.item_ops();
        let id = ItemId::from_raw(self.id);
        let content = self.title.is_some()
            || self.description.is_some()
            || self.done_means.is_some()
            || self.status.is_some();
        let kinds = [
            content,
            self.link.is_some(),
            self.unlink.is_some(),
            self.assignee.is_some(),
        ];
        if kinds.into_iter().filter(|given| *given).count() != 1 {
            return Err(OperationError::invalid(
                "一次 update 只改一样：内容与状态、link、unlink、assignee 分开调",
            ));
        }
        if let Some(assignee) = self.assignee {
            let to = match assignee.trim() {
                who if who.eq_ignore_ascii_case("user") => "owner",
                who => who,
            };
            bot_messages::assign(call.app.bots(), id.as_str(), to, self.note).await?;
            let query = ItemShowQuery {
                session: Some(call.who.session.clone()),
            };
            return Ok(text(render::item_line(&items.show(id, query).await?.item)));
        }
        let mut request = ItemActionRequest {
            note: self.note,
            expected_revision: self.revision,
            session: Some(call.who.session.clone()),
            run: Some(call.who.run.clone()),
            ..Default::default()
        };
        let verb = if let Some(raw) = self.link.as_ref().or(self.unlink.as_ref()) {
            request.link = Some(link_of(raw)?);
            request.remove = self.unlink.is_some();
            ItemVerb::Link
        } else {
            let closing = match self.status {
                Some(ItemStatus::Done) => Some(ItemVerb::Done),
                Some(ItemStatus::Canceled) => Some(ItemVerb::Cancel),
                _ => None,
            };
            if closing.is_some()
                && (self.title.is_some() || self.description.is_some() || self.done_means.is_some())
            {
                return Err(OperationError::invalid(
                    "结案和改内容分开调：先改内容，再 update { id, status }",
                ));
            }
            if closing.is_none() {
                request.title = self.title;
                request.description = self.description;
                request.done_means = self.done_means;
                request.status = self.status;
            }
            request.checked = self.checked;
            request.force = self.force;
            closing.unwrap_or(ItemVerb::Set)
        };
        let detail = items.act(&Idempotency::new(), id, verb, request).await?;
        Ok(text(render::item_line(&detail.item)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_told_apart_by_how_it_is_written() {
        assert!(
            matches!(link_of("#k3x9qa").unwrap(), ItemLink::Worker { handle } if handle == "k3x9qa")
        );
        assert!(matches!(
            link_of("https://example.com/pr/1").unwrap(),
            ItemLink::Url { .. }
        ));
        assert!(matches!(
            link_of("docs/plan.md").unwrap(),
            ItemLink::File { .. }
        ));
    }
}

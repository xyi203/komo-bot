//! 对话里等用户点的卡片：先问再做的动作、等用户发的邮件、没连接的应用（`docs/confirm.md`）。
//!
//! 拦在工具的 `prepare`（`runtime::guard`）：没有执行，Bot 收到一句「卡片已经给用户了」，这一轮照常结束。
//! 用户点了允许，同一次提交里记下「这件事放行一次」并叫醒那个会话；Bot 照原样再做一次就放行。

mod apps;
mod connect;
mod lexer;
mod mail;
pub(crate) mod readonly;
pub(crate) mod shell;
mod store;

use std::sync::Arc;

use komo_kernel::durable::{SessionKind, SessionLifecycle};
use komo_kernel::protocol::http::{
    Card, CardActRequest, CardChoice, CardContent, CommandReply, ConfirmCard, ErrorCode,
    PermissionsResponse,
};
use komo_kernel::protocol::sse::GlobalChange;
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::DurableError;
use komo_tools::mcp::McpHub;
use serde_json::json;

use crate::base::Base;
use crate::chat::chats::say::{Say, SaySource, origin_of};
use crate::chat::sessions::SessionError;
use crate::error::{OperationError, OperationResult};
use crate::notify::NotifyEvent;
use store::{State, Stored};

pub(crate) use apps::{tool_rule, verb};
pub(crate) use connect::app_title;
pub(crate) use store::NewRule;

/// 卡片子系统的门面。
pub struct Cards {
    base: Arc<Base>,
    mcp: Arc<McpHub>,
}

/// 一件要先问的事。
pub(crate) struct Ask {
    pub session: SessionId,
    /// 这次调用：放行记在它头上，重启后再问一遍还认得。
    pub call: String,
    /// 同一件事的摘要：允许的只是这一件。
    pub subject: String,
    pub title: String,
    pub detail: String,
    pub place: Option<String>,
    /// 全都在「不用问」里就放行；空 = 每次都要问。
    pub rules: Vec<NewRule>,
}

/// 问的结果。
pub(crate) enum Verdict {
    Pass,
    /// 卡片在等用户点。
    Waiting {
        card: String,
    },
}

fn failed(error: DurableError) -> OperationError {
    SessionError::from(error).into()
}

fn gone() -> OperationError {
    OperationError::new(ErrorCode::Conflict, "这张卡片已经处理过了")
}

impl Cards {
    pub fn new(base: Arc<Base>, mcp: Arc<McpHub>) -> Self {
        Self { base, mcp }
    }

    /// 还没点的卡片，最早的在前。会话已经不在了的不算。
    pub(crate) async fn open(&self) -> OperationResult<Vec<Card>> {
        let core = self.base.core()?;
        let stored = store::read_cards(&*core.storage).await.map_err(failed)?;
        let mut out = Vec::new();
        for stored in stored.cards {
            if stored.state != State::Open {
                continue;
            }
            let session = core.storage.session(stored.card.session.as_str()).await;
            if let Ok(Some(record)) = session
                && record.lifecycle == SessionLifecycle::Active
            {
                out.push(stored.card);
            }
        }
        Ok(out)
    }

    pub async fn permissions(&self) -> OperationResult<PermissionsResponse> {
        let core = self.base.core()?;
        let stored = store::read_rules(&*core.storage).await.map_err(failed)?;
        let rules = stored.rules.into_iter().rev().map(|stored| stored.rule);
        Ok(PermissionsResponse {
            rules: rules.collect(),
        })
    }

    pub async fn forget(&self, id: &str) -> OperationResult<PermissionsResponse> {
        let core = self.base.core()?;
        let id = id.to_owned();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut rules = store::load_rules(tx).await?;
                    rules.rules.retain(|stored| stored.rule.id != id);
                    store::save_rules(tx, &rules).await
                })
            })
            .await
            .map_err(failed)?;
        self.permissions().await
    }

    /// 这件事能不能直接做；不能就出一张卡片（已经有一张在等就用那张）。
    pub(crate) async fn ask(&self, ask: Ask) -> OperationResult<Verdict> {
        let core = self.base.core()?;
        core.engine.resume();
        let (verdict, card) = core
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    if store::load_rules(tx).await?.cover(&ask.rules) {
                        return Ok((Verdict::Pass, None));
                    }
                    let now = tx.now();
                    let mut cards = store::load_cards(tx).await?;
                    if cards.spend(&ask.session, &ask.subject, &ask.call, now) {
                        store::save_cards(tx, &cards).await?;
                        return Ok((Verdict::Pass, None));
                    }
                    if let Some(open) = cards.open_on(&ask.session, &ask.subject) {
                        let card = open.card.id.clone();
                        return Ok((Verdict::Waiting { card }, None));
                    }
                    let labels: Vec<&str> =
                        ask.rules.iter().map(|rule| rule.label.as_str()).collect();
                    let content = CardContent::Confirm(ConfirmCard {
                        title: ask.title,
                        detail: ask.detail,
                        place: ask.place,
                        always: (!labels.is_empty()).then(|| labels.join("、")),
                    });
                    let stored = cards.add(&ask.session, ask.subject, content, now);
                    stored.rules = ask.rules;
                    let card = stored.card.clone();
                    store::save_cards(tx, &cards).await?;
                    let id = card.id.clone();
                    Ok((Verdict::Waiting { card: id }, Some(card)))
                })
            })
            .await
            .map_err(failed)?;
        if let Some(card) = card {
            self.announce(&card).await;
        }
        Ok(verdict)
    }

    /// 用户在卡片上点了一下。
    pub async fn act(&self, id: &str, request: CardActRequest) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let cards = store::read_cards(&*core.storage).await.map_err(failed)?;
        let stored = cards
            .cards
            .into_iter()
            .find(|stored| stored.card.id == id && stored.state == State::Open)
            .ok_or_else(gone)?;
        let text = match (&stored.card.content, request.choice) {
            (CardContent::Confirm(card), choice) => {
                if choice == CardChoice::Always && card.always.is_none() {
                    return Err(OperationError::invalid("这件事每次都要问"));
                }
                let answer = match choice {
                    CardChoice::Once => "允许这次",
                    CardChoice::Always => "以后都允许",
                    CardChoice::No => "不允许",
                };
                let question = format!("{}：{}", card.title, first_line(&card.detail));
                self.settle(&stored, choice, question, answer).await?;
                answer.to_owned()
            }
            (CardContent::Connect(card), CardChoice::No) => {
                let question = format!("连接 {}", card.title);
                self.settle(&stored, CardChoice::No, question, "先不连")
                    .await?;
                "先不连".to_owned()
            }
            (CardContent::Connect(_), _) => {
                return Err(OperationError::invalid("登录完会自动连上，不用点这里"));
            }
            (CardContent::Mail(_), CardChoice::No) => self.discard_mail(&stored).await?,
            (CardContent::Mail(_), choice) => {
                let edit = request
                    .mail
                    .ok_or_else(|| OperationError::invalid("发邮件要带上卡片里的内容"))?;
                self.send_mail(stored, edit, choice == CardChoice::Always)
                    .await?
            }
        };
        self.changed();
        Ok(CommandReply { text, handle: None })
    }

    /// 收起卡片并叫醒出卡片的会话，同一次提交。允许的留着，等 Bot 照原样再做一次时用掉。
    async fn settle(
        &self,
        stored: &Stored,
        choice: CardChoice,
        question: String,
        answer: &'static str,
    ) -> OperationResult<()> {
        let core = self.base.core()?;
        core.engine.resume();
        let harness = core.harness.clone();
        let id = stored.card.id.clone();
        let session = stored.card.session.clone();
        let done = core
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    let Some(stored) = cards.find(&id).filter(|card| card.state == State::Open)
                    else {
                        return Ok(false);
                    };
                    let rules = stored.rules.clone();
                    let record = tx.session(session.as_str()).await?;
                    let now = tx.now();
                    if choice == CardChoice::Always {
                        let mut known = store::load_rules(tx).await?;
                        known.add(rules, now);
                        store::save_rules(tx, &known).await?;
                    }
                    match choice {
                        CardChoice::Once => cards.allow(&id, now),
                        // 「以后都允许」由规则放行，再留一次的话删掉规则还能多跑一回。
                        CardChoice::Always | CardChoice::No => cards.remove(&id),
                    }
                    store::save_cards(tx, &cards).await?;
                    if let Some(record) = record {
                        harness
                            .wake_with_user_answer(
                                tx,
                                record.current_branch,
                                json!({ "card": id, "answer": answer }),
                                format!(
                                    "[唤醒 · 用户答复 确认 #{id}] 问：{question}\n答：{answer}"
                                ),
                                format!("card-answer:{id}"),
                            )
                            .await?;
                    }
                    Ok(true)
                })
            })
            .await
            .map_err(failed)?;
        if done { Ok(()) } else { Err(gone()) }
    }

    /// 清单变了：网页重取，通知用户有一张新的在等。
    async fn announce(&self, card: &Card) {
        self.changed();
        let Ok(core) = self.base.core() else { return };
        let Ok(record) = core.session(card.session.as_str()).await else {
            return;
        };
        let snapshot = self.base.snapshot();
        let default = &snapshot.agent.default_bot;
        let bot = core
            .bot_of(&record, default)
            .await
            .unwrap_or_else(|_| default.clone());
        self.base.notify(NotifyEvent::CardPosted {
            card: card.id.clone(),
            bot,
            text: summary(card),
            origin: origin_of(&snapshot, &record),
        });
    }

    /// 卡片跟事项的提问画在一起，用同一种变化帧让网页重取。
    fn changed(&self) {
        let changed = Vec::new();
        self.base
            .hub
            .global
            .publish(GlobalChange::Items { changed });
    }

    /// 在对话里留一行回执。后台任务的卡片在 Bot 的主对话里，回执也落在那里。
    async fn receipt(&self, stored: &Stored, text: String) -> OperationResult<()> {
        let core = self.base.core()?;
        let record = core.session(stored.card.session.as_str()).await?;
        let session = if record.kind == SessionKind::Task {
            let default = self.base.snapshot().agent.default_bot.clone();
            let bot = core.bot_of(&record, &default).await?;
            core.main_session(&bot).await?.0.id
        } else {
            record.id
        };
        core.say_in(
            &session,
            Say {
                text,
                model_note: None,
                source: SaySource::Receipt,
                key: format!("card-receipt:{}", stored.card.id),
                data: json!({}),
            },
        )
        .await?;
        Ok(())
    }
}

fn first_line(text: &str) -> String {
    const MAX: usize = 200;
    let line = text.trim().lines().next().unwrap_or_default();
    if line.chars().count() > MAX || text.trim().lines().count() > 1 {
        format!("{}…", line.chars().take(MAX).collect::<String>())
    } else {
        line.to_owned()
    }
}

/// 通知里的一句话。邮件的正文与收件人不进系统通知。
fn summary(card: &Card) -> String {
    match &card.content {
        CardContent::Confirm(confirm) => {
            format!("要你同意：{}", confirm.title)
        }
        CardContent::Mail(mail) => format!("写好了一封邮件，等你发：{}", mail.subject),
        CardContent::Connect(connect) => format!("要先连接 {}", connect.title),
    }
}

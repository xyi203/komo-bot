//! Item 的评论日志与向主人提问（`komo item note|ask|answer`，`docs/lean.md` §7.2、§7.3、§7.5）。
//!
//! 评论存在 `durable.db` 的 document 里，不在 `aux.db`：两处要求"同一次提交"——`item.answer` 写答复评论的
//! 同时往提问的会话放唤醒输入；worker 交回时 report 评论与 `task.result` 同在一次提交。`aux.db` 与
//! `durable.db` 不是一个库，做不到原子，所以评论日志跟着唤醒一起放在引擎这边（deviation：设计写的是
//! `matter_notes` 表）。
//!
//! - `komo.item_notes`（Session 级，key = Item id）：`{ nextSeq, notes }`，只追加。句柄是种类首字母加
//!   Item 内的序号（`q2`），序号一直往前，条目被截掉也不重用。
//! - `komo.item_asks`（Session 级，一份）：未答的问题的清单 `(item, 句柄)`，"等你"清单不必逐个 Item 翻。
//!
//! 一个问题记下提问的会话（conversation）：答复就唤醒它。输入是 `item.answer`，不在
//! [`is_trigger_input`](super::super::confirm::is_trigger_input) 里——主人亲自答的，所以那一轮按有人
//! 值守处理（被点名的对外工具直接放行，`confirm::attended`）。

use jiff::Timestamp;
use komo_kernel::durable::{
    Content, ConversationId, DocumentAddress, DocumentScope, SessionLifecycle, Storage,
    SubmissionId,
};
use komo_kernel::protocol::matter::{MatterNote, NoteKind};
use komo_kernel::types::ids::SessionId;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::api::CliCaller;
use super::is_stopped;
use crate::durable::engine::Engine;
use crate::durable::error::DurableError;
use crate::durable::harness::inbox::{self, InputEntry, SubmissionDraft, WhenBusy};
use crate::durable::harness::submit::Harness;
use crate::durable::tx::Tx;

pub const NOTES_KIND: &str = "komo.item_notes";
pub const ASKS_KIND: &str = "komo.item_asks";
/// 主人答复唤醒提问会话的输入的 entry kind。
pub const ITEM_ANSWER_ENTRY: &str = "item.answer";
const VERSION: u32 = 1;
/// 一个 Item 的日志最多留多少条；超出的从最早的已了结的条目开始丢（未答的问题不丢）。
const MAX_NOTES: usize = 400;

fn notes_address(item: &str) -> DocumentAddress {
    DocumentAddress {
        kind: NOTES_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: Some(item.to_owned()),
    }
}

fn asks_address() -> DocumentAddress {
    DocumentAddress {
        kind: ASKS_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    note: MatterNote,
    /// 问题：提问的会话在哪个 conversation 里（答复唤醒它）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asker: Option<ConversationId>,
    /// 提问的那条 Run（`KOMO_RUN`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<SubmissionId>,
    /// 写这一条的请求键：重发同一个键不再写第二条。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemNotes {
    next_seq: u32,
    notes: Vec<Stored>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OpenAsk {
    item: String,
    id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Asks {
    open: Vec<OpenAsk>,
}

fn parse<T: serde::de::DeserializeOwned>(
    kind: &str,
    value: serde_json::Value,
) -> Result<T, DurableError> {
    serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("{kind} is malformed: {e}")))
}

async fn load_notes(tx: &mut Tx, item: &str) -> Result<ItemNotes, DurableError> {
    match tx.document(&notes_address(item)).await? {
        None => Ok(ItemNotes::default()),
        Some((_, value)) => parse(NOTES_KIND, value),
    }
}

async fn store_notes(tx: &mut Tx, item: &str, notes: &ItemNotes) -> Result<(), DurableError> {
    let value = serde_json::to_value(notes).expect("ItemNotes 可序列化");
    tx.put_document(notes_address(item), VERSION, value).await
}

async fn load_asks(tx: &mut Tx) -> Result<Asks, DurableError> {
    match tx.document(&asks_address()).await? {
        None => Ok(Asks::default()),
        Some((_, value)) => parse(ASKS_KIND, value),
    }
}

async fn store_asks(tx: &mut Tx, asks: &Asks) -> Result<(), DurableError> {
    let value = serde_json::to_value(asks).expect("Asks 可序列化");
    tx.put_document(asks_address(), VERSION, value).await
}

fn clock(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// 这个问题答过没有：有一条 `answer_of` 指着它的答复。
fn answer_of<'a>(notes: &'a ItemNotes, question: &str) -> Option<&'a Stored> {
    notes
        .notes
        .iter()
        .find(|stored| stored.note.answer_of.as_deref() == Some(question))
}

fn open_question_of(notes: &ItemNotes) -> Option<&Stored> {
    notes.notes.iter().find(|stored| {
        stored.note.kind == NoteKind::Question && answer_of(notes, &stored.note.id).is_none()
    })
}

/// 追加一条：分配句柄、超出上限时丢最早的已了结条目。
fn push(
    notes: &mut ItemNotes,
    kind: NoteKind,
    author: String,
    body: String,
    session: Option<SessionId>,
    at: i64,
    extra: Stored,
) -> MatterNote {
    notes.next_seq += 1;
    let note = MatterNote {
        id: format!("{}{}", kind.letter(), notes.next_seq),
        kind,
        author,
        body,
        options: extra.note.options.clone(),
        recommend: extra.note.recommend.clone(),
        answer_of: extra.note.answer_of.clone(),
        session,
        created_at: clock(at),
    };
    notes.notes.push(Stored {
        note: note.clone(),
        ..extra
    });
    while notes.notes.len() > MAX_NOTES {
        let drop = notes.notes.iter().position(|stored| {
            stored.note.kind != NoteKind::Question || answer_of(notes, &stored.note.id).is_some()
        });
        match drop {
            Some(at) => {
                notes.notes.remove(at);
            }
            None => break,
        }
    }
    note
}

fn blank(key: Option<String>) -> Stored {
    Stored {
        note: MatterNote {
            id: String::new(),
            kind: NoteKind::Note,
            author: String::new(),
            body: String::new(),
            options: Vec::new(),
            recommend: None,
            answer_of: None,
            session: None,
            created_at: Timestamp::UNIX_EPOCH,
        },
        asker: None,
        run: None,
        key,
    }
}

/// 已提交的评论日志，最早的在前。
pub async fn notes_of(storage: &dyn Storage, item: &str) -> Result<Vec<MatterNote>, DurableError> {
    match storage.find_document(&notes_address(item)).await? {
        None => Ok(Vec::new()),
        Some(record) => Ok(parse::<ItemNotes>(NOTES_KIND, record.value)?
            .notes
            .into_iter()
            .map(|stored| stored.note)
            .collect()),
    }
}

/// 全部未答的问题：`(Item id, 问题)`，最早的在前。
pub async fn open_asks(storage: &dyn Storage) -> Result<Vec<(String, MatterNote)>, DurableError> {
    let asks: Asks = match storage.find_document(&asks_address()).await? {
        None => return Ok(Vec::new()),
        Some(record) => parse(ASKS_KIND, record.value)?,
    };
    let mut out = Vec::new();
    for open in asks.open {
        let notes = match storage.find_document(&notes_address(&open.item)).await? {
            None => continue,
            Some(record) => parse::<ItemNotes>(NOTES_KIND, record.value)?,
        };
        if let Some(stored) = notes
            .notes
            .into_iter()
            .find(|stored| stored.note.id == open.id)
        {
            out.push((open.item, stored.note));
        }
    }
    out.sort_by_key(|(_, note)| note.created_at);
    Ok(out)
}

/// worker 交回时写的 report 评论，与 `task.result` 同一次提交（[`super::report`] 调）。
pub(super) async fn append_report(
    tx: &mut Tx,
    item: &str,
    handle: &str,
    session: Option<SessionId>,
    body: String,
    key: String,
) -> Result<(), DurableError> {
    let mut notes = load_notes(tx, item).await?;
    if notes
        .notes
        .iter()
        .any(|stored| stored.key.as_deref() == Some(key.as_str()))
    {
        return Ok(());
    }
    let now = tx.now();
    push(
        &mut notes,
        NoteKind::Report,
        format!("task:{handle}"),
        body,
        session,
        now,
        blank(Some(key)),
    );
    store_notes(tx, item, &notes).await
}

/// 向主人提问要的东西（文字、选项已由 Gateway 校验过）。
pub struct Ask {
    /// `agent:<会话>` / `task:<短号>`。
    pub author: String,
    /// 提问的会话：评论里链到它，答复唤醒它所在的 conversation。
    pub session: SessionId,
    pub question: String,
    pub options: Vec<String>,
    pub recommend: Option<String>,
    /// 撤掉这条还没答的，换成这一条。
    pub replace: Option<String>,
}

/// 答复的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Answered {
    pub note: MatterNote,
    pub question: MatterNote,
    /// 有没有往提问的会话放唤醒输入（会话已经不在了就只记答复）。
    pub woke: bool,
    /// 这个键之前已经答过同样的话：什么都没再写。
    pub repeated: bool,
}

impl Harness {
    /// `komo item note` / 网页上的备注。`key` 相同不重复写。
    pub async fn item_note(
        &self,
        engine: &Engine,
        item: &str,
        author: String,
        body: String,
        key: Option<String>,
    ) -> Result<MatterNote, DurableError> {
        let item = item.to_owned();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut notes = load_notes(tx, &item).await?;
                    if let Some(key) = &key
                        && let Some(known) = notes
                            .notes
                            .iter()
                            .find(|stored| stored.key.as_deref() == Some(key.as_str()))
                    {
                        return Ok(known.note.clone());
                    }
                    let now = tx.now();
                    let note = push(
                        &mut notes,
                        NoteKind::Note,
                        author,
                        body,
                        None,
                        now,
                        blank(key),
                    );
                    store_notes(tx, &item, &notes).await?;
                    Ok(note)
                })
            })
            .await
    }

    /// `komo item ask`：记一条问题，登进"等你"。`Err(text)` 是被拒绝的原因（给模型看）。
    pub async fn item_ask(
        &self,
        engine: &Engine,
        who: &CliCaller,
        item: &str,
        ask: Ask,
        key: String,
    ) -> Result<Result<MatterNote, String>, DurableError> {
        engine.resume();
        let who = who.clone();
        let item = item.to_owned();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut notes = load_notes(tx, &item).await?;
                    if let Some(known) = notes
                        .notes
                        .iter()
                        .find(|stored| stored.key.as_deref() == Some(key.as_str()))
                    {
                        return Ok(Ok(known.note.clone()));
                    }
                    if let Some(refused) = super::api::check_run(tx, &who).await? {
                        return Ok(Err(refused.text));
                    }
                    let now = tx.now();
                    let mut asks = load_asks(tx).await?;
                    if let Some(open) = open_question_of(&notes).map(|stored| stored.note.id.clone())
                    {
                        if ask.replace.as_deref() != Some(open.as_str()) {
                            return Ok(Err(format!(
                                "{item} 已有未答的 #{open}，先等答复或 komo item ask {item} --replace {open} …"
                            )));
                        }
                        push(
                            &mut notes,
                            NoteKind::Answer,
                            ask.author.clone(),
                            "（提问已撤回，换了一条）".to_owned(),
                            None,
                            now,
                            Stored {
                                note: MatterNote {
                                    answer_of: Some(open.clone()),
                                    ..blank(None).note
                                },
                                ..blank(None)
                            },
                        );
                        asks.open
                            .retain(|entry| !(entry.item == item && entry.id == open));
                    } else if let Some(replace) = &ask.replace {
                        return Ok(Err(format!(
                            "{item} 没有未答的 #{replace}：直接 komo item ask {item} --question …"
                        )));
                    }
                    let mut stored = blank(Some(key));
                    stored.note.options = ask.options;
                    stored.note.recommend = ask.recommend;
                    stored.asker = Some(who.conversation);
                    stored.run = Some(who.run);
                    let note = push(
                        &mut notes,
                        NoteKind::Question,
                        ask.author,
                        ask.question,
                        Some(ask.session),
                        now,
                        stored,
                    );
                    asks.open.push(OpenAsk {
                        item: item.clone(),
                        id: note.id.clone(),
                    });
                    store_notes(tx, &item, &notes).await?;
                    store_asks(tx, &asks).await?;
                    Ok(Ok(note))
                })
            })
            .await
    }

    /// `komo item answer` / 网页点选：写答复评论，并往提问的会话放 `item.answer`（同一次提交）。
    /// `label` 是唤醒抬头里写的 Item（id 加标题）。`Err(text)` 是被拒绝的原因。
    pub async fn item_answer(
        &self,
        engine: &Engine,
        item: &str,
        label: String,
        question: &str,
        answer: String,
        key: Option<String>,
    ) -> Result<Result<Answered, String>, DurableError> {
        engine.resume();
        let generation = self.generation_task().clone();
        let item = item.to_owned();
        let question = question.trim_start_matches('#').to_owned();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut notes = load_notes(tx, &item).await?;
                    let Some(asked) = notes
                        .notes
                        .iter()
                        .find(|stored| {
                            stored.note.kind == NoteKind::Question && stored.note.id == question
                        })
                        .cloned()
                    else {
                        return Ok(Err(format!(
                            "{item} 没有问题 #{question}：komo item show {item} 看评论里的问题句柄"
                        )));
                    };
                    if let Some(done) = answer_of(&notes, &question) {
                        // 同一个键重发：回第一次的结果，什么都不再写。
                        let same_key = key.is_some() && done.key == key;
                        return Ok(if same_key || done.note.body == answer {
                            Ok(Answered {
                                note: done.note.clone(),
                                question: asked.note,
                                woke: false,
                                repeated: true,
                            })
                        } else {
                            Err(format!("#{question} 已经答过了：{}", done.note.body))
                        });
                    }
                    let now = tx.now();
                    let note = push(
                        &mut notes,
                        NoteKind::Answer,
                        "operator".to_owned(),
                        answer.clone(),
                        None,
                        now,
                        Stored {
                            note: MatterNote {
                                answer_of: Some(question.clone()),
                                ..blank(None).note
                            },
                            key,
                            ..blank(None)
                        },
                    );
                    store_notes(tx, &item, &notes).await?;
                    let mut asks = load_asks(tx).await?;
                    asks.open
                        .retain(|entry| !(entry.item == item && entry.id == question));
                    store_asks(tx, &asks).await?;

                    let woke = match asked.asker {
                        Some(conversation) => {
                            let present = match tx.conversation(conversation).await? {
                                None => false,
                                Some(row) => match row.session.as_deref() {
                                    None => true,
                                    Some(session) => tx.session(session).await?.is_none_or(|row| {
                                        row.lifecycle == SessionLifecycle::Active
                                    }),
                                },
                            };
                            if present && !is_stopped(tx, conversation).await? {
                                let recommended =
                                    asked.note.recommend.as_deref() == Some(answer.as_str());
                                let text = format!(
                                    "[唤醒 · 主人答复 {label} #{question}] 问：{}\n答：{answer}{}",
                                    asked.note.body,
                                    if recommended { "（推荐项）" } else { "" }
                                );
                                let draft = SubmissionDraft::Input {
                                    content: Content::Text(text),
                                    entry: Some(InputEntry::new(
                                        ITEM_ANSWER_ENTRY,
                                        Some(json!({
                                            "item": item,
                                            "question": question,
                                            "answer": answer,
                                        })),
                                    )),
                                    // 排在后面起新的一轮：答复是这一轮的起始输入，有人值守按它算
                                    // （并进正在跑的 Run 就沿用那条 Run 的出身了）。
                                    when_busy: WhenBusy::FollowUp,
                                    request_id: Some(format!("item-answer:{item}:{question}")),
                                    internal: true,
                                };
                                inbox::admit(
                                    tx,
                                    &generation,
                                    conversation,
                                    &draft,
                                    generation.modes(),
                                )
                                .await?;
                                true
                            } else {
                                false
                            }
                        }
                        None => false,
                    };
                    Ok(Ok(Answered {
                        note,
                        question: asked.note,
                        woke,
                        repeated: false,
                    }))
                })
            })
            .await
    }
}

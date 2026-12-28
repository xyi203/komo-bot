//! Item 的评论日志与向用户提问（`komo item comment|answer`，`docs/lean.md` §7.2、§7.3、§7.5）。
//!
//! 评论存在 `durable.db` 的 document 里，不在 `aux.db`：两处要求"同一次提交"——[`item_answer`] 写答复评论的
//! 同时往提问的会话放唤醒输入；worker 交回时 report 评论与 `task.result` 同在一次提交。`aux.db` 与
//! `durable.db` 不是一个库，做不到原子，所以评论日志跟着唤醒一起放在引擎这边（deviation：设计写的是
//! `matter_notes` 表）。规则在这里，runtime 只给提交内能用的执行原语：
//! `Harness::wake_with_user_answer`（放唤醒输入）、`api::check_run`（核对 `KOMO_RUN`）、
//! `OrchestrationHooks::worker_reported`（worker 交回的提交内钩子，实现见 `runtime/orchestration.rs`，
//! 调 [`append_report`]）。
//!
//! - `komo.item_notes`（Session 级，key = Item id）：`{ nextSeq, notes }`，只追加。句柄是种类首字母加
//!   Item 内的序号（`q2`），序号一直往前，条目被截掉也不重用。
//! - `komo.item_asks`（Session 级，一份）：未答的问题的清单 `(item, 句柄)`，"等你"清单不必逐个 Item 翻。
//!
//! 一个问题记下提问的会话（conversation）：答复就唤醒它。输入是 `item.answer`，不在
//! `is_trigger_input` 里——用户亲自答的，所以那一轮按有人值守处理（被点名的对外工具直接放行，
//! `confirm::attended`）。
//!
//! 持久化格式（document kind、版本、serde 形状、文案）是旧数据的读法，改动要带迁移。

use jiff::Timestamp;
use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope, Storage, SubmissionId};
use komo_kernel::protocol::item::{ItemNote, NoteKind};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::CliCaller;
use komo_runtime::durable::harness::orchestration::api::check_run;
use komo_runtime::durable::{DurableError, Tx};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::durable::DurableCore;

pub const NOTES_KIND: &str = "komo.item_notes";
pub const ASKS_KIND: &str = "komo.item_asks";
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
    note: ItemNote,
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
) -> ItemNote {
    notes.next_seq += 1;
    let note = ItemNote {
        id: format!("{}{}", kind.letter(), notes.next_seq),
        kind,
        author,
        body,
        options: extra.note.options.clone(),
        recommend: extra.note.recommend.clone(),
        secret: extra.note.secret.clone(),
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
        note: ItemNote {
            id: String::new(),
            kind: NoteKind::Note,
            author: String::new(),
            body: String::new(),
            options: Vec::new(),
            recommend: None,
            secret: None,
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
pub async fn notes_of(storage: &dyn Storage, item: &str) -> Result<Vec<ItemNote>, DurableError> {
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
pub async fn open_asks(storage: &dyn Storage) -> Result<Vec<(String, ItemNote)>, DurableError> {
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

/// worker 交回时写的 report 评论，与 `task.result` 同一次提交：由 `OrchestrationHooks::worker_reported`
/// 在 runtime 的收尾提交闭包内调（`runtime/orchestration.rs`）。只读写 document，不做表读。
pub(crate) async fn append_report(
    tx: &mut Tx,
    item: &str,
    handle: &str,
    session: Option<SessionId>,
    body: &str,
    key: &str,
) -> Result<(), DurableError> {
    let mut notes = load_notes(tx, item).await?;
    if notes
        .notes
        .iter()
        .any(|stored| stored.key.as_deref() == Some(key))
    {
        return Ok(());
    }
    let now = tx.now();
    push(
        &mut notes,
        NoteKind::Report,
        format!("task:{handle}"),
        body.to_owned(),
        session,
        now,
        blank(Some(key.to_owned())),
    );
    store_notes(tx, item, &notes).await
}

/// 向用户提问要的东西（文字、选项已由 Gateway 校验过）。
pub struct Ask {
    /// `agent:<会话>` / `task:<短号>`。
    pub author: String,
    /// 提问的会话：评论里链到它，答复唤醒它所在的 conversation。
    pub session: SessionId,
    pub question: String,
    pub options: Vec<String>,
    pub recommend: Option<String>,
    /// 要的是保险库里的这个密钥（那时没有选项）。
    pub secret: Option<String>,
    /// 撤掉这条还没答的，换成这一条。
    pub replace: Option<String>,
}

/// 答复的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Answered {
    pub note: ItemNote,
    pub question: ItemNote,
    /// 有没有往提问的会话放唤醒输入（会话已经不在了就只记答复）。
    pub woke: bool,
    /// 这个键之前已经答过同样的话：什么都没再写。
    pub repeated: bool,
}

/// `komo item comment` / 网页上的备注。`key` 相同不重复写。
pub async fn item_note(
    core: &DurableCore,
    item: &str,
    author: String,
    body: String,
    key: Option<String>,
) -> Result<ItemNote, DurableError> {
    let item = item.to_owned();
    core.engine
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

/// `komo item comment --ask`：记一条问题，登进"等你"。`Err(text)` 是被拒绝的原因（给模型看）。
pub async fn item_ask(
    core: &DurableCore,
    who: &CliCaller,
    item: &str,
    ask: Ask,
    key: String,
) -> Result<Result<ItemNote, String>, DurableError> {
    core.engine.resume();
    let who = who.clone();
    let item = item.to_owned();
    core.engine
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
                if let Some(refused) = check_run(tx, &who).await? {
                    return Ok(Err(refused.text));
                }
                let now = tx.now();
                let mut asks = load_asks(tx).await?;
                if let Some(open) = open_question_of(&notes).map(|stored| stored.note.id.clone()) {
                    if ask.replace.as_deref() != Some(open.as_str()) {
                        return Ok(Err(format!(
                            "{item} 已有未答的 #{open}，先等答复或 komo item comment {item} --ask … --replace {open}"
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
                            note: ItemNote {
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
                        "{item} 没有未答的 #{replace}：直接 komo item comment {item} --ask …"
                    )));
                }
                let mut stored = blank(Some(key));
                stored.note.options = ask.options;
                stored.note.recommend = ask.recommend;
                stored.note.secret = ask.secret;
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

/// 唤醒抬头：`label` 是 Item（id 加标题），`recommended` 是答的正好是推荐项。
pub(super) fn wake_text(
    label: &str,
    question: &str,
    asked: &str,
    answer: &str,
    recommended: bool,
) -> String {
    format!(
        "[唤醒 · 用户答复 {label} #{question}] 问：{asked}\n答：{answer}{}",
        if recommended { "（推荐项）" } else { "" }
    )
}

/// `komo item answer` / 网页点选：写答复评论，并往提问的会话放 `item.answer`（同一次提交）。
/// `label` 是唤醒抬头里写的 Item（id 加标题）。`Err(text)` 是被拒绝的原因。
pub async fn item_answer(
    core: &DurableCore,
    item: &str,
    label: String,
    question: &str,
    answer: String,
    key: Option<String>,
) -> Result<Result<Answered, String>, DurableError> {
    core.engine.resume();
    let harness = core.harness.clone();
    let item = item.to_owned();
    let question = question.trim_start_matches('#').to_owned();
    core.engine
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
                        note: ItemNote {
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
                        let recommended = asked.note.recommend.as_deref() == Some(answer.as_str());
                        let text =
                            wake_text(&label, &question, &asked.note.body, &answer, recommended);
                        harness
                            .wake_with_user_answer(
                                tx,
                                conversation,
                                json!({ "item": item, "question": question, "answer": answer }),
                                text,
                                format!("item-answer:{item}:{question}"),
                            )
                            .await?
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use komo_kernel::durable::{ConversationId, ROOT_CONVERSATION_ID, SubmissionId};
    use komo_kernel::traits::Clock;
    use komo_runtime::durable::harness::orchestration::{TaskDoc, store_task_doc};
    use komo_runtime::durable::harness::{
        Harness, ITEM_ANSWER_ENTRY, InboxItem, NoOrchestration, live_address,
    };

    use super::*;
    use crate::runtime::assemble::{build_hooks, new_slot};
    use crate::test_support::FakeLlm;

    #[derive(Debug)]
    struct FixedClock;
    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_millisecond(1_700_000_000_000).unwrap()
        }
    }

    /// 根 conversation 的 ID（`create_root_conversation` 保留的那个）。
    fn root() -> ConversationId {
        ROOT_CONVERSATION_ID
    }

    /// 打开一个库：根 conversation 上有一条"进行中"的 Run（只写 `komo.live`，不起任务）。引擎先 resume，
    /// 再种 Run——`item_ask` / `item_answer` 自己也会 resume，晚于种 Run 的话调度的启动恢复会碰到
    /// 一条没有任务的 Run。返回 `(core, who)`，`who` 是那条 Run 的身份。
    async fn open_with_run(dir: &std::path::Path) -> (Arc<DurableCore>, CliCaller) {
        let core = DurableCore::open(
            dir,
            Arc::new(FixedClock),
            FakeLlm::new(vec![]),
            build_hooks(&new_slot()),
            Arc::new(NoOrchestration),
            None,
        )
        .await
        .unwrap();
        core.resume();
        let run = SubmissionId::new(7);
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    tx.create_root_conversation().await?;
                    let live = serde_json::json!({ "run": { "task": 1, "inputs": [7] } });
                    tx.put_document(live_address(root()), 1, live).await
                })
            })
            .await
            .unwrap();
        (
            core,
            CliCaller {
                conversation: root(),
                run,
            },
        )
    }

    fn ask(question: &str, replace: Option<&str>) -> Ask {
        Ask {
            secret: None,
            author: "agent:sess-1".into(),
            session: SessionId::from_raw("sess-1"),
            question: question.into(),
            options: vec!["A. 立即回滚".into(), "B. 先观察 30 分钟".into()],
            recommend: Some("B. 先观察 30 分钟".into()),
            replace: replace.map(str::to_owned),
        }
    }

    /// 问题落进评论日志、进"等你"清单；同一个请求键重发得到同一条；同一个 Item 已有未答的就拒，
    /// 报错写明怎么换（`--replace`）；换掉之后旧的那条有一条撤回的答复，清单里只剩新的。
    /// （原 runtime `a_question_is_logged_listed_deduplicated_and_only_one_may_be_open`）
    #[tokio::test]
    async fn a_question_is_logged_listed_deduplicated_and_only_one_may_be_open() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        let first = item_ask(
            &core,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .expect("问得出去");
        assert_eq!(first.id, "q1");
        assert_eq!(first.kind, NoteKind::Question);
        assert_eq!(first.recommend.as_deref(), Some("B. 先观察 30 分钟"));
        let again = item_ask(
            &core,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .expect("同键重发");
        assert_eq!(again, first, "同一个请求键得到同一条");

        let refused = item_ask(
            &core,
            &who,
            "i-3",
            ask("换个问法", None),
            "cli:run:2".into(),
        )
        .await
        .unwrap()
        .expect_err("同一个 Item 同时只有一个未答的问题");
        assert!(refused.contains("i-3 已有未答的 #q1"), "{refused}");
        assert!(refused.contains("--replace q1"), "{refused}");

        let open = open_asks(&*core.storage).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].0, "i-3");

        let replaced = item_ask(
            &core,
            &who,
            "i-3",
            ask("换个问法", Some("q1")),
            "cli:run:3".into(),
        )
        .await
        .unwrap()
        .expect("--replace 换掉未答的");
        assert_eq!(replaced.id, "q3", "撤回也占一个序号");
        let open = open_asks(&*core.storage).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1.id, "q3");
        let log = notes_of(&*core.storage, "i-3").await.unwrap();
        assert_eq!(
            log.iter().map(|note| note.id.as_str()).collect::<Vec<_>>(),
            ["q1", "a2", "q3"]
        );
    }

    /// 没有未答的问题却带 `--replace`：拒绝，不写任何东西。
    #[tokio::test]
    async fn replace_without_an_open_question_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        let refused = item_ask(
            &core,
            &who,
            "i-3",
            ask("换个问法", Some("q1")),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .expect_err("没有可换的");
        assert!(refused.contains("i-3 没有未答的 #q1"), "{refused}");
        assert!(notes_of(&*core.storage, "i-3").await.unwrap().is_empty());
    }

    /// 不在当前 Run 里不能问（后台留下的进程、已结束的 Run）。
    /// （原 runtime `asking_from_a_run_that_is_not_current_is_refused`）
    #[tokio::test]
    async fn asking_from_a_run_that_is_not_current_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        let stale = CliCaller {
            conversation: root(),
            run: SubmissionId::new(who.run.get() + 1000),
        };
        let refused = item_ask(
            &core,
            &stale,
            "i-3",
            ask("回滚吗？", None),
            "cli:stale:1".into(),
        )
        .await
        .unwrap()
        .expect_err("Run 已结束");
        assert!(refused.contains("Run 已结束"), "{refused}");
        assert!(open_asks(&*core.storage).await.unwrap().is_empty());
    }

    /// 答复写评论、把问题从清单里划掉，并往提问的会话放 `item.answer`（同一次提交）；再答一次不再唤醒，
    /// 改口被拒，问不存在的问题被拒。唤醒本身（自己起一轮、可调对外工具、忙时 FollowUp）由 runtime 的
    /// `wake_with_user_answer` 测试守住。（原 runtime `an_answer_wakes_the_asking_session_…` 的评论与清单部分）
    #[tokio::test]
    async fn an_answer_is_logged_clears_the_list_and_wakes_once() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        let asked = item_ask(
            &core,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .unwrap();

        let answered = item_answer(
            &core,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "B. 先观察 30 分钟".into(),
            None,
        )
        .await
        .unwrap()
        .expect("答得出去");
        assert!(answered.woke);
        assert!(!answered.repeated);
        assert_eq!(answered.note.kind, NoteKind::Answer);
        assert_eq!(answered.note.answer_of.as_deref(), Some(asked.id.as_str()));
        assert!(open_asks(&*core.storage).await.unwrap().is_empty());

        // Run 还开着：唤醒的输入排成 FollowUp，entry 是 item.answer，附加数据带着答复。
        let inbox = Harness::inbox(&*core.storage, root()).await.unwrap();
        match inbox.items.as_slice() {
            [
                InboxItem::FollowUp {
                    internal: true,
                    entry: Some(entry),
                    ..
                },
            ] => {
                assert_eq!(entry.kind, ITEM_ANSWER_ENTRY);
                assert_eq!(
                    entry.data,
                    Some(serde_json::json!({
                        "item": "i-3", "question": "q1", "answer": "B. 先观察 30 分钟"
                    }))
                );
            }
            other => panic!("收件箱里应有一条 item.answer 的 FollowUp：{other:?}"),
        }

        // 再答：同样的话是同一条（不再唤醒）；不一样的话被拒。
        let repeat = item_answer(
            &core,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "B. 先观察 30 分钟".into(),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(repeat.repeated && !repeat.woke);
        let changed = item_answer(
            &core,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "A. 立即回滚".into(),
            None,
        )
        .await
        .unwrap()
        .expect_err("答过的不改口");
        assert!(changed.contains("#q1 已经答过了"), "{changed}");
        let unknown = item_answer(&core, "i-3", "i-3".into(), "q9", "A".into(), None)
            .await
            .unwrap()
            .expect_err("没有这个问题");
        assert!(unknown.contains("没有问题 #q9"), "{unknown}");
        let inbox = Harness::inbox(&*core.storage, root()).await.unwrap();
        assert_eq!(inbox.items.len(), 1, "重复答复与被拒的答复都不再唤醒");
    }

    /// 同一个键重发（即便话不同）回第一次的结果，什么都不再写。
    #[tokio::test]
    async fn an_answer_repeated_with_the_same_key_returns_the_first_result() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        item_ask(
            &core,
            &who,
            "i-3",
            ask("回滚吗？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .unwrap();
        let first = item_answer(
            &core,
            "i-3",
            "i-3".into(),
            "#q1",
            "A. 立即回滚".into(),
            Some("web:1".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let again = item_answer(
            &core,
            "i-3",
            "i-3".into(),
            "q1",
            "B. 先观察 30 分钟".into(),
            Some("web:1".into()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(again.repeated && !again.woke);
        assert_eq!(again.note, first.note);
    }

    /// 提问的会话已经是被停下的任务：只记答复，不唤醒。
    #[tokio::test]
    async fn an_answer_to_a_stopped_conversation_is_logged_without_waking() {
        let dir = tempfile::tempdir().unwrap();
        let (core, who) = open_with_run(dir.path()).await;
        item_ask(
            &core,
            &who,
            "i-3",
            ask("回滚吗？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .unwrap();
        let stopped: TaskDoc = serde_json::from_value(
            serde_json::json!({ "parent": 1, "anchor": 2, "title": "t", "stopped": true }),
        )
        .unwrap();
        core.engine
            .commit(move |tx| Box::pin(async move { store_task_doc(tx, root(), &stopped).await }))
            .await
            .unwrap();
        let answered = item_answer(&core, "i-3", "i-3".into(), "q1", "A".into(), None)
            .await
            .unwrap()
            .unwrap();
        assert!(!answered.woke);
        assert_eq!(answered.note.kind, NoteKind::Answer);
        assert!(open_asks(&*core.storage).await.unwrap().is_empty());
        let inbox = Harness::inbox(&*core.storage, root()).await.unwrap();
        assert!(inbox.items.is_empty());
    }

    /// 备注：同一个键不重复写；序号一直往前。
    #[tokio::test]
    async fn a_note_with_the_same_key_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = open_with_run(dir.path()).await;
        let first = item_note(
            &core,
            "i-3",
            "operator".into(),
            "看一眼".into(),
            Some("k1".into()),
        )
        .await
        .unwrap();
        let again = item_note(
            &core,
            "i-3",
            "operator".into(),
            "看一眼".into(),
            Some("k1".into()),
        )
        .await
        .unwrap();
        assert_eq!(first, again);
        let next = item_note(&core, "i-3", "operator".into(), "再看".into(), None)
            .await
            .unwrap();
        assert_eq!(next.id, "n2");
        assert_eq!(notes_of(&*core.storage, "i-3").await.unwrap().len(), 2);
    }

    /// worker 交回写的 report 评论：作者是 `task:{短号}`、带会话链接；同一个键重放不写第二条。
    /// 与 `task.result` 同一次提交由 runtime 的 `worker_reported` 测试守住。
    #[tokio::test]
    async fn a_report_note_is_written_once_per_key() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = open_with_run(dir.path()).await;
        for _ in 0..2 {
            core.engine
                .commit(|tx| {
                    Box::pin(async move {
                        append_report(
                            tx,
                            "i-3",
                            "c",
                            Some(SessionId::from_raw("sess-w")),
                            "「查空调」已完成\nAC is on",
                            "task-result:3:9",
                        )
                        .await
                    })
                })
                .await
                .unwrap();
        }
        let log = notes_of(&*core.storage, "i-3").await.unwrap();
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0].kind, NoteKind::Report);
        assert_eq!(log[0].author, "task:c");
        assert_eq!(log[0].session, Some(SessionId::from_raw("sess-w")));
        assert!(log[0].body.contains("AC is on"));
    }

    /// 日志超过上限时丢最早的已了结条目，未答的问题不丢；句柄序号不重用。
    #[test]
    fn the_log_drops_the_oldest_settled_entries_but_keeps_open_questions() {
        let mut notes = ItemNotes::default();
        let mut question = blank(None);
        question.note.kind = NoteKind::Question;
        let q = push(
            &mut notes,
            NoteKind::Question,
            "agent:s".into(),
            "问".into(),
            None,
            1,
            question,
        );
        for n in 0..MAX_NOTES + 5 {
            push(
                &mut notes,
                NoteKind::Note,
                "operator".into(),
                format!("备注 {n}"),
                None,
                2,
                blank(None),
            );
        }
        assert_eq!(notes.notes.len(), MAX_NOTES);
        assert!(
            notes.notes.iter().any(|stored| stored.note.id == q.id),
            "未答的问题不丢"
        );
        assert_eq!(notes.next_seq as usize, MAX_NOTES + 6, "序号不重用");
        assert!(
            notes
                .notes
                .iter()
                .all(|stored| stored.note.body != "备注 0"),
            "最早的备注被丢了"
        );
    }

    /// 唤醒抬头的文案是模型看到的东西：逐字不变。
    #[test]
    fn the_wake_text_names_the_item_the_question_and_the_recommendation() {
        assert_eq!(
            wake_text(
                "i-3「owl 发布观察」",
                "q1",
                "要不要现在回滚？",
                "B. 先观察 30 分钟",
                true
            ),
            "[唤醒 · 用户答复 i-3「owl 发布观察」 #q1] 问：要不要现在回滚？\n答：B. 先观察 30 分钟（推荐项）"
        );
        assert_eq!(
            wake_text("i-3", "q1", "问", "答", false),
            "[唤醒 · 用户答复 i-3 #q1] 问：问\n答：答"
        );
    }
}

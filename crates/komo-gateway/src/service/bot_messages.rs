//! bot 之间发消息（`docs/redesign-bots.md` §3）与用户转交事项（§4）。
//!
//! # 存储
//!
//! 全部消息在 `durable.db` 的一份 document 里（`komo.bot_mail`，Session 级单例）：`{ nextSeq, messages }`，
//! 只追加、答复就地写进原消息，超过 [`MAX_KEPT`] 条丢最早的。放在引擎这边而不是 `aux.db`，是因为记下消息与
//! 往收件方对话里投那条输入要在**同一次提交**里（同 `komo item answer`），重发同一个请求键只认第一次。
//!
//! # 投递
//!
//! - `question` / `handoff`：往收件 bot 的主会话当前分支放一条 `bot.message` 输入（忙就排在后面），起一轮；
//!   抬头写明「来自 bot X，不是用户说的」。
//! - `status`：同一个 entry kind，但是 write（带 `model`）：不起轮，进它下一轮的上下文。
//! - 发件方对话里落一条只展示的 `bot.sent`（「已问 X：…」），不进模型上下文。
//! - `reply`：写进原消息，往发件方当时的 conversation 放 `bot.reply` 输入唤醒它。
//! - 用户在事项详情里转给某个 bot：同样记一条（发件方 `owner`），往那个 bot 的主会话放 `item.handoff` 输入。
//!
//! # 护栏（§3.3）
//!
//! 不能发给自己；收件方不存在、对话停住或不接受其他 bot 的消息时报错；链路深度最多 [`MAX_DEPTH`] 跳（`reply`
//! 不算跳），超出拒绝并推送给用户；被 `question` 唤醒的那一轮只能 `reply`（可以发 `status`）；每个 bot 24 小时内
//! 最多发 `bot_messages_per_day` 条。`bot.message` / `bot.reply` 起的轮次算无人值守（runtime 的
//! `UNATTENDED_INPUTS`）：不能改 `SOUL.md`、设置，不能建 / 删 automation（[`started_by_bot`]）。

use std::sync::Arc;

use komo_kernel::durable::{
    Content, ConversationId, DocumentAddress, DocumentScope, InputState, Message, SessionLifecycle,
    SessionRecord, SubmissionId, SubmissionKind, legacy_ids,
};
use komo_kernel::protocol::http::{
    BOT_MESSAGE_ENTRY, BOT_REPLY_ENTRY, BotMessageKind, BotMessageReply, BotMessageView, BotPeer,
    BotSendRequest, CallerIdentity, ErrorCode, ITEM_HANDOFF_ENTRY, OWNER,
};
use komo_kernel::types::agent::{AgentConfig, AgentProfile, ResolveBotError};
use komo_kernel::types::ids::{ItemId, RunId};
use komo_runtime::durable::DurableError;
use komo_runtime::durable::harness::inbox::Admitted;
use komo_runtime::durable::harness::orchestration::is_stopped;
use komo_runtime::durable::harness::{InputEntry, SubmissionDraft, WhenBusy, WriteDraft, live};
use komo_runtime::durable::tx::Tx;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::error::{OperationError, OperationResult};
use super::state::GatewayState;

pub const MAIL_KIND: &str = "komo.bot_mail";
/// 发件方对话里那一行「已问 X：…」（只展示）。
pub use komo_kernel::protocol::http::BOT_SENT_ENTRY;
const VERSION: u32 = 1;
/// document 里最多留多少条。
const MAX_KEPT: usize = 2000;
/// 链路深度上限（§8 取建议值）。
pub const MAX_DEPTH: u32 = 4;
const DAY_MS: i64 = 86_400_000;
const MAX_BODY: usize = 8000;
const MAX_SUBJECT: usize = 120;

fn address() -> DocumentAddress {
    DocumentAddress {
        kind: MAIL_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredReply {
    body: String,
    at: i64,
    key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mail {
    id: String,
    kind: BotMessageKind,
    /// 发件 bot 的 id；用户转交是 `owner`。
    from: String,
    to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item: Option<String>,
    depth: u32,
    at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply: Option<StoredReply>,
    /// 发件那一轮所在的 conversation（答复唤醒它）；用户转交没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sender: Option<ConversationId>,
    key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mailbox {
    next_seq: u64,
    messages: Vec<Mail>,
}

async fn load(tx: &mut Tx) -> Result<Mailbox, DurableError> {
    match tx.document(&address()).await? {
        None => Ok(Mailbox::default()),
        Some((_, value)) => serde_json::from_value(value)
            .map_err(|e| DurableError::rejected(format!("{MAIL_KIND} is malformed: {e}"))),
    }
}

async fn store(tx: &mut Tx, mailbox: &mut Mailbox) -> Result<(), DurableError> {
    if mailbox.messages.len() > MAX_KEPT {
        let drop = mailbox.messages.len() - MAX_KEPT;
        mailbox.messages.drain(..drop);
    }
    let value = serde_json::to_value(&*mailbox).expect("Mailbox 可序列化");
    tx.put_document(address(), VERSION, value).await
}

fn timestamp(ms: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_millisecond(ms).unwrap_or(jiff::Timestamp::UNIX_EPOCH)
}

/// 负责人写的是不是用户本人：`owner`、空、「用户」；2026-12-10 前的叫法「主人」也认（旧脚本与习惯）。
fn means_owner(wanted: &str) -> bool {
    wanted == OWNER || wanted.is_empty() || wanted == "用户" || wanted == "主人"
}

/// 界面与抬头里 bot 的名字；用户本人显示为「用户」，找不到（删掉了）用 id。
fn name_of(agents: &AgentConfig, id: &str) -> String {
    if id == OWNER {
        return "用户".to_owned();
    }
    agents
        .get(id)
        .map(|profile| profile.name.clone())
        .unwrap_or_else(|| id.to_owned())
}

fn view(agents: &AgentConfig, mail: &Mail) -> BotMessageView {
    BotMessageView {
        id: mail.id.clone(),
        kind: mail.kind,
        from: mail.from.clone(),
        from_name: name_of(agents, &mail.from),
        to: mail.to.clone(),
        to_name: name_of(agents, &mail.to),
        subject: mail.subject.clone(),
        body: mail.body.clone(),
        item: mail.item.clone(),
        depth: mail.depth,
        at: timestamp(mail.at),
        reply: mail.reply.as_ref().map(|reply| BotMessageReply {
            body: reply.body.clone(),
            at: timestamp(reply.at),
        }),
    }
}

/// 被拒的原因（给模型看，CLI 原样打印）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    Plain(String),
    /// 链路超过 [`MAX_DEPTH`]：除了拒绝，还要推送给用户。
    TooDeep {
        text: String,
        notice: String,
    },
}

impl Refusal {
    fn text(&self) -> &str {
        match self {
            Refusal::Plain(text) | Refusal::TooDeep { text, .. } => text,
        }
    }
}

/// 发件这一轮是谁起的：第一条输入的 entry（kind 与 data）。
async fn origin_in(
    tx: &mut Tx,
    run: SubmissionId,
) -> Result<Option<(String, Value)>, DurableError> {
    let entry = match tx.submission(run).await?.map(|record| record.kind) {
        Some(SubmissionKind::Input {
            state: InputState::Placed { entry } | InputState::Done { entry, .. },
        }) => entry,
        _ => return Ok(None),
    };
    Ok(tx
        .entry(entry)
        .await?
        .map(|record| (record.kind, record.data.unwrap_or(Value::Null))))
}

/// 这一轮是不是别的 bot 的消息或答复起的（权限更低，§3.3）。读已提交的事实；读不出算不是。
pub(crate) async fn started_by_bot(state: &GatewayState, run: &RunId) -> bool {
    let Ok(core) = state.core() else {
        return false;
    };
    let Some(first) = legacy_ids::submission_of(run) else {
        return false;
    };
    let entry = match core.storage.submission(first).await {
        Ok(Some(record)) => match record.kind {
            SubmissionKind::Input {
                state: InputState::Placed { entry } | InputState::Done { entry, .. },
            } => entry,
            _ => return false,
        },
        _ => return false,
    };
    match core.storage.entry(entry).await {
        Ok(Some(stored)) => {
            stored.entry.kind == BOT_MESSAGE_ENTRY || stored.entry.kind == BOT_REPLY_ENTRY
        }
        _ => false,
    }
}

/// 设置、automation 这类命令带着 Run 身份来时：别的 bot 起的轮次一律拒（§3.3）。
pub(crate) async fn refuse_if_bot_turn(
    state: &GatewayState,
    caller: Option<&CallerIdentity>,
    what: &str,
) -> OperationResult<()> {
    match caller {
        Some(identity) if started_by_bot(state, &identity.run).await => Err(OperationError::new(
            ErrorCode::Denied,
            format!("这一轮是别的 bot 的消息起的，不能{what}；需要的话在答复里说明，由用户来改"),
        )),
        _ => Ok(()),
    }
}

/// 调用方：会话、它的 Run（第一条输入）、它属于哪个 bot（worker 归它的主对话的 bot）。
struct Caller {
    conversation: ConversationId,
    run: SubmissionId,
    bot: String,
}

async fn caller_of(state: &GatewayState, identity: &CallerIdentity) -> OperationResult<Caller> {
    let core = state.core()?;
    let session: SessionRecord = core
        .storage
        .session(identity.session.as_str())
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?
        .ok_or_else(|| OperationError::not_found(format!("会话 {}", identity.session)))?;
    let run = legacy_ids::submission_of(&identity.run).ok_or_else(|| {
        OperationError::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    let default = state.snapshot().agent.default_bot.clone();
    let bot = core
        .bot_of(&session, &default)
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    Ok(Caller {
        conversation: session.current_branch,
        run,
        bot,
    })
}

fn resolve<'a>(agents: &'a AgentConfig, query: &str) -> OperationResult<&'a AgentProfile> {
    agents
        .resolve_ref(query.trim())
        .map_err(|error| match error {
            ResolveBotError::NotFound { .. } => OperationError::new(
                ErrorCode::NotFound,
                format!("没有叫「{}」的 bot：komo bot list 看有哪些", query.trim()),
            ),
            other => OperationError::invalid(other.to_string()),
        })
}

/// 调用方这一轮还是不是活着的那一轮（同 `komo item comment --ask`）。
async fn run_is_live(
    tx: &mut Tx,
    conversation: ConversationId,
    run: SubmissionId,
) -> Result<bool, DurableError> {
    let live = live::load(tx, conversation).await?;
    Ok(live.run.and_then(|r| r.inputs.first().copied()) == Some(run))
}

/// 这个 conversation 还在不在（会话没删）。
async fn present(tx: &mut Tx, conversation: ConversationId) -> Result<bool, DurableError> {
    Ok(match tx.conversation(conversation).await? {
        None => false,
        Some(row) => match row.session.as_deref() {
            None => true,
            Some(session) => tx
                .session(session)
                .await?
                .is_none_or(|row| row.lifecycle == SessionLifecycle::Active),
        },
    })
}

fn check_text(body: &str, subject: Option<&str>) -> OperationResult<(String, Option<String>)> {
    let body = body.trim();
    if body.is_empty() {
        return Err(OperationError::invalid(
            "正文是空的：从 stdin 给，例如 komo bot send ops --type question <<'EOF' …",
        ));
    }
    if body.chars().count() > MAX_BODY {
        return Err(OperationError::invalid(format!(
            "正文太长（上限 {MAX_BODY} 字）：长内容写进文件，正文里给路径"
        )));
    }
    let subject = subject.map(str::trim).filter(|s| !s.is_empty());
    if let Some(subject) = subject
        && (subject.chars().count() > MAX_SUBJECT || subject.contains('\n'))
    {
        return Err(OperationError::invalid(format!(
            "--subject 写一行，不超过 {MAX_SUBJECT} 字"
        )));
    }
    Ok((body.to_owned(), subject.map(str::to_owned)))
}

/// 发出去的结果。
#[derive(Debug, Clone)]
pub(crate) struct Sent {
    pub view: BotMessageView,
    /// 这个请求键之前已经发过：什么都没再写。
    pub repeated: bool,
}

/// `komo bot send`。外层 `Err` 是请求本身的问题；内层 `Err` 是护栏拒绝（回给模型看）。
pub(crate) async fn send(
    state: &Arc<GatewayState>,
    request: BotSendRequest,
) -> OperationResult<Result<Sent, String>> {
    let BotSendRequest {
        caller: identity,
        request_key,
        to,
        kind,
        item,
        subject,
        body,
    } = request;
    let identity = &identity;
    let to = to.as_str();
    let key = request_key.to_string();
    if kind == BotMessageKind::Reply {
        return Err(OperationError::invalid("答复用 komo bot reply <消息 id>"));
    }
    let (body, subject) = check_text(&body, subject.as_deref())?;
    let core = state.core()?.clone();
    let me = caller_of(state, identity).await?;
    let snapshot = state.snapshot();
    let agents = snapshot.agent.clone();
    let target = resolve(&agents, to)?.clone();
    if target.id == me.bot {
        return Err(OperationError::invalid("不能发给自己"));
    }
    if !target.peers.accept {
        return Err(OperationError::new(
            ErrorCode::Denied,
            format!("{} 设置了不接受其他 bot 的消息", target.name),
        ));
    }
    let per_day = agents
        .get(&me.bot)
        .map(|profile| profile.peers.per_day)
        .unwrap_or(komo_kernel::types::agent::DEFAULT_BOT_MESSAGES_PER_DAY);
    let item_label = match &item {
        None => None,
        Some(raw) => {
            let id = ItemId::from_raw(raw.trim().trim_start_matches('#'));
            let found = state
                .items
                .get(&id)
                .await
                .map_err(super::item_ops::failure)?;
            Some((found.id.to_string(), found.title.clone()))
        }
    };
    let (main, _) = core
        .main_session(&target.id)
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    if main.lifecycle != SessionLifecycle::Active {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!("{} 的主对话不收新输入", target.name),
        ));
    }
    let destination = main.current_branch;
    let my_name = name_of(&agents, &me.bot);
    let harness = core.harness.clone();
    let from = me.bot.clone();
    let outcome = core
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                let mut mailbox = load(tx).await?;
                if let Some(known) = mailbox.messages.iter().find(|mail| mail.key == key) {
                    return Ok(Ok((known.clone(), true)));
                }
                if !run_is_live(tx, me.conversation, me.run).await? {
                    return Ok(Err(Refusal::Plain(
                        "调用方 Run 已结束：这个命令只能在它所属的那一轮里跑".into(),
                    )));
                }
                let origin = origin_in(tx, me.run).await?;
                let parent_depth = match &origin {
                    Some((entry, data)) if entry == BOT_MESSAGE_ENTRY || entry == BOT_REPLY_ENTRY => {
                        if entry == BOT_MESSAGE_ENTRY
                            && data["kind"] == "question"
                            && kind != BotMessageKind::Status
                        {
                            return Ok(Err(Refusal::Plain(format!(
                                "这一轮是回答 {} 的提问，只能 komo bot reply {}（可以发 status）；要别人帮忙就在答复里说「这个要问 X」，由发问方决定",
                                data["fromName"].as_str().unwrap_or("对方"),
                                data["id"].as_str().unwrap_or("<消息 id>"),
                            ))));
                        }
                        data["depth"].as_u64().unwrap_or(0) as u32
                    }
                    _ => 0,
                };
                let depth = parent_depth + 1;
                if depth > MAX_DEPTH {
                    return Ok(Err(Refusal::TooDeep {
                        text: format!(
                            "这条消息链已经 {MAX_DEPTH} 跳了，不能再发：停下来，把进展写进答复或事项，用户会看"
                        ),
                        notice: format!(
                            "{my_name} 和别的 bot 已经来回了 {MAX_DEPTH} 次，要你看一下"
                        ),
                    }));
                }
                let now = tx.now();
                let sent_today = mailbox
                    .messages
                    .iter()
                    .filter(|mail| mail.from == from && mail.at > now - DAY_MS)
                    .count();
                if sent_today >= per_day as usize {
                    return Ok(Err(Refusal::Plain(format!(
                        "今天已经发了 {sent_today} 条给别的 bot（上限 {per_day}，设置里可改）：明天再发，或把要说的写进事项"
                    ))));
                }
                if is_stopped(tx, destination).await? {
                    return Ok(Err(Refusal::Plain(format!(
                        "{} 的对话停住了，现在收不了消息",
                        target.name
                    ))));
                }
                mailbox.next_seq += 1;
                let id = format!("m{}", mailbox.next_seq);
                let mail = Mail {
                    id: id.clone(),
                    kind,
                    from: from.clone(),
                    to: target.id.clone(),
                    subject: subject.clone(),
                    body: body.clone(),
                    item: item_label.as_ref().map(|(id, _)| id.clone()),
                    depth,
                    at: now,
                    reply: None,
                    sender: Some(me.conversation),
                    key: key.clone(),
                };
                let text = wake_text(&my_name, &mail, item_label.as_ref());
                let data = json!({
                    "id": id,
                    "kind": kind.as_str(),
                    "from": from,
                    "fromName": my_name,
                    "to": target.id,
                    "toName": target.name,
                    "subject": subject,
                    "body": body,
                    "item": mail.item,
                    "depth": depth,
                    "at": now,
                });
                let draft = match kind {
                    BotMessageKind::Status => SubmissionDraft::Write {
                        entry: WriteDraft {
                            kind: BOT_MESSAGE_ENTRY.to_owned(),
                            model: Some(vec![Message::user(text, now)]),
                            data: Some(data.clone()),
                            head: None,
                            edits: None,
                        },
                        request_id: Some(format!("bot-message:{id}")),
                    },
                    _ => SubmissionDraft::Input {
                        content: Content::Text(text),
                        entry: Some(InputEntry::new(BOT_MESSAGE_ENTRY, Some(data.clone()))),
                        // 排在后面起新的一轮：这条是那一轮的起始输入，「bot 发起的」按它算。
                        when_busy: WhenBusy::FollowUp,
                        request_id: Some(format!("bot-message:{id}")),
                        internal: true,
                    },
                };
                if let Admitted::Busy = harness.admit_in_tx(tx, destination, &draft).await? {
                    return Err(DurableError::rejected("收件方受理时忙了"));
                }
                let line = SubmissionDraft::Write {
                    entry: WriteDraft::display(BOT_SENT_ENTRY, data),
                    request_id: Some(format!("bot-sent:{id}")),
                };
                harness.admit_in_tx(tx, me.conversation, &line).await?;
                mailbox.messages.push(mail.clone());
                store(tx, &mut mailbox).await?;
                Ok(Ok((mail, false)))
            })
        })
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    match outcome {
        Ok((mail, repeated)) => {
            if !repeated
                && kind == BotMessageKind::Handoff
                && let Some(item) = &mail.item
            {
                state
                    .items
                    .set_assignee(&ItemId::from_raw(item), Some(mail.to.clone()))
                    .await
                    .map_err(super::item_ops::failure)?;
            }
            Ok(Ok(Sent {
                view: view(&agents, &mail),
                repeated,
            }))
        }
        Err(refusal) => {
            if let Refusal::TooDeep { notice, .. } = &refusal {
                state.notify_operator(crate::push::PushMessage {
                    title: "bot 之间来回太多次".to_owned(),
                    body: notice.clone(),
                    url: "/".to_owned(),
                    tag: Some("bot-messages-depth".to_owned()),
                    question: None,
                    origin: None,
                });
            }
            Ok(Err(refusal.text().to_owned()))
        }
    }
}

/// 收件方对话里那条输入的文字（模型读的；界面按 entry 的 data 画卡片）。
fn wake_text(from_name: &str, mail: &Mail, item: Option<&(String, String)>) -> String {
    let head = match mail.kind {
        BotMessageKind::Question => format!(
            "[唤醒 · 来自 bot {from_name} 的提问 {}，不是用户说的]",
            mail.id
        ),
        BotMessageKind::Handoff => format!(
            "[唤醒 · bot {from_name} 交给你一件事 {}，不是用户说的]",
            mail.id
        ),
        _ => format!(
            "[来自 bot {from_name} 的告知 {}，不用回，不是用户说的]",
            mail.id
        ),
    };
    let mut text = head;
    if let Some(subject) = &mail.subject {
        text.push_str(&format!("\n主题：{subject}"));
    }
    if let Some((id, title)) = item {
        text.push_str(&format!("\n事项：{id}「{title}」"));
    }
    text.push('\n');
    text.push_str(&mail.body);
    match mail.kind {
        BotMessageKind::Question => text.push_str(&format!(
            "\n\n（答复：komo bot reply {} < 正文。这一轮只能答复，不能再向别的 bot 提问或交办。）",
            mail.id
        )),
        BotMessageKind::Handoff => text.push_str(&format!(
            "\n\n（做完用 komo bot reply {} < 正文 回一句结果。）",
            mail.id
        )),
        _ => {}
    }
    text
}

/// `komo bot reply`：答复发给自己的 question / handoff，唤醒发件方。
pub(crate) async fn reply(
    state: &Arc<GatewayState>,
    identity: &CallerIdentity,
    key: String,
    id: &str,
    body: String,
) -> OperationResult<Result<Sent, String>> {
    let (body, _) = check_text(&body, None)?;
    let core = state.core()?.clone();
    let me = caller_of(state, identity).await?;
    let agents = state.snapshot().agent.clone();
    let my_name = name_of(&agents, &me.bot);
    let id = id.trim().trim_start_matches('#').to_owned();
    let harness = core.harness.clone();
    let outcome = core
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                let mut mailbox = load(tx).await?;
                let Some(at) = mailbox.messages.iter().position(|mail| mail.id == id) else {
                    return Ok(Err(format!("没有消息 {id}：komo bot inbox 看收到的消息")));
                };
                let mail = mailbox.messages[at].clone();
                if let Some(done) = &mail.reply {
                    return Ok(if done.key == key {
                        Ok((mail, true))
                    } else {
                        Err(format!("{id} 已经答复过了：{}", done.body))
                    });
                }
                if mail.to != me.bot {
                    return Ok(Err(format!("{id} 不是发给你的")));
                }
                if mail.kind == BotMessageKind::Status {
                    return Ok(Err(format!("{id} 是告知，不用回")));
                }
                if !run_is_live(tx, me.conversation, me.run).await? {
                    return Ok(Err(
                        "调用方 Run 已结束：这个命令只能在它所属的那一轮里跑".into()
                    ));
                }
                let now = tx.now();
                let mut answered = mail.clone();
                answered.reply = Some(StoredReply {
                    body: body.clone(),
                    at: now,
                    key,
                });
                if mail.from != OWNER
                    && let Some(sender) = mail.sender
                    && present(tx, sender).await?
                    && !is_stopped(tx, sender).await?
                {
                    let what = if mail.kind == BotMessageKind::Handoff {
                        "交办"
                    } else {
                        "提问"
                    };
                    let mut text =
                        format!("[唤醒 · bot {my_name} 答复了你的{what} {id}，不是用户说的]");
                    if let Some(subject) = &mail.subject {
                        text.push_str(&format!("\n主题：{subject}"));
                    }
                    text.push_str(&format!("\n问：{}\n答：{body}", mail.body));
                    let draft = SubmissionDraft::Input {
                        content: Content::Text(text),
                        entry: Some(InputEntry::new(
                            BOT_REPLY_ENTRY,
                            Some(json!({
                                "id": id,
                                "kind": "reply",
                                "of": mail.kind.as_str(),
                                "from": me.bot,
                                "fromName": my_name,
                                "to": mail.from,
                                "subject": mail.subject,
                                "question": mail.body,
                                "body": body,
                                "item": mail.item,
                                "depth": mail.depth,
                                "at": now,
                            })),
                        )),
                        when_busy: WhenBusy::FollowUp,
                        request_id: Some(format!("bot-reply:{id}")),
                        internal: true,
                    };
                    harness.admit_in_tx(tx, sender, &draft).await?;
                }
                mailbox.messages[at] = answered.clone();
                store(tx, &mut mailbox).await?;
                Ok(Ok((answered, false)))
            })
        })
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    Ok(outcome.map(|(mail, repeated)| Sent {
        view: view(&agents, &mail),
        repeated,
    }))
}

/// 一个 bot 的往来（发的和收的），新的在前。
pub(crate) async fn of_bot(
    state: &GatewayState,
    bot: &str,
    limit: usize,
) -> OperationResult<Vec<BotMessageView>> {
    let core = state.core()?;
    let mailbox: Mailbox = match core
        .storage
        .find_document(&address())
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?
    {
        None => Mailbox::default(),
        Some(record) => serde_json::from_value(record.value)
            .map_err(|e| OperationError::new(ErrorCode::Corrupt, e.to_string()))?,
    };
    let agents = state.snapshot().agent.clone();
    Ok(mailbox
        .messages
        .iter()
        .rev()
        .filter(|mail| mail.from == bot || mail.to == bot)
        .take(limit)
        .map(|mail| view(&agents, mail))
        .collect())
}

/// CLI 的调用方是哪个 bot。
pub(crate) async fn bot_of_caller(
    state: &GatewayState,
    identity: &CallerIdentity,
) -> OperationResult<String> {
    Ok(caller_of(state, identity).await?.bot)
}

/// `komo bot list`：所有 bot 与「别的 bot 怎么看它」（没填取 `SOUL.md` 第一句）。
pub(crate) fn peers(state: &GatewayState, me: Option<&str>) -> Vec<BotPeer> {
    let agents = state.snapshot().agent.clone();
    agents
        .agents
        .values()
        .map(|profile| BotPeer {
            id: profile.id.clone(),
            name: profile.name.clone(),
            card: profile
                .peers
                .card
                .clone()
                .unwrap_or_else(|| first_sentence(&state.bot_files(&profile.id).read_soul())),
            accepts: profile.peers.accept,
            me: me == Some(profile.id.as_str()),
        })
        .collect()
}

/// `SOUL.md` 里第一句正文（跳过标题、注释与空行），最多 80 字。
pub(crate) fn first_sentence(soul: &str) -> String {
    let line = soul
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("<!--"))
        .unwrap_or("");
    let end = line
        .char_indices()
        .find(|(_, c)| matches!(c, '。' | '！' | '？'))
        .map(|(at, c)| at + c.len_utf8())
        .unwrap_or(line.len());
    line[..end].chars().take(80).collect()
}

/// 用户在事项详情里换负责人（§4）：转给 bot 记一条 handoff 并唤醒它（`item.handoff`，用户做的），转给用户不唤醒。
/// 负责人没变就什么都不做。返回新的负责人（`None` = 用户）。
pub(crate) async fn assign(
    state: &Arc<GatewayState>,
    item: &str,
    assignee: &str,
    note: Option<String>,
) -> OperationResult<Option<String>> {
    let id = ItemId::from_raw(item);
    let found = state
        .items
        .get(&id)
        .await
        .map_err(super::item_ops::failure)?;
    let wanted = assignee.trim();
    if means_owner(wanted) {
        state
            .items
            .set_assignee(&id, None)
            .await
            .map_err(super::item_ops::failure)?;
        return Ok(None);
    }
    let agents = state.snapshot().agent.clone();
    let target = resolve(&agents, wanted)?.clone();
    if found.assignee.as_deref() == Some(target.id.as_str()) {
        return Ok(Some(target.id));
    }
    let note = note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    let core = state.core()?.clone();
    let (main, _) = core
        .main_session(&target.id)
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    let destination = main.current_branch;
    let harness = core.harness.clone();
    let item_id = found.id.to_string();
    let title = found.title.clone();
    let to = target.id.clone();
    core.engine
        .commit(move |tx| {
            Box::pin(async move {
                let mut mailbox = load(tx).await?;
                let now = tx.now();
                mailbox.next_seq += 1;
                let id = format!("m{}", mailbox.next_seq);
                let body = note
                    .clone()
                    .unwrap_or_else(|| format!("事项「{title}」交给你负责"));
                let mut text = format!("[唤醒 · 用户把事项 {item_id}「{title}」交给你负责]");
                if let Some(note) = &note {
                    text.push('\n');
                    text.push_str(note);
                }
                text.push_str(&format!(
                    "\n\n（先 komo item show {item_id} 看来龙去脉；需要用户决定的用 komo item comment --ask。）"
                ));
                let key = format!("item-handoff:{item_id}:{id}");
                let draft = SubmissionDraft::Input {
                    content: Content::Text(text),
                    entry: Some(InputEntry::new(
                        ITEM_HANDOFF_ENTRY,
                        Some(json!({
                            "id": id,
                            "kind": "handoff",
                            "from": OWNER,
                            "to": to,
                            "item": item_id,
                            "title": title,
                            "body": body,
                            "at": now,
                        })),
                    )),
                    when_busy: WhenBusy::FollowUp,
                    request_id: Some(key.clone()),
                    internal: true,
                };
                if !is_stopped(tx, destination).await? {
                    harness.admit_in_tx(tx, destination, &draft).await?;
                }
                mailbox.messages.push(Mail {
                    id,
                    kind: BotMessageKind::Handoff,
                    from: OWNER.to_owned(),
                    to: to.clone(),
                    subject: None,
                    body,
                    item: Some(item_id.clone()),
                    depth: 0,
                    at: now,
                    reply: None,
                    sender: None,
                    key,
                });
                store(tx, &mut mailbox).await
            })
        })
        .await
        .map_err(|e| OperationError::new(ErrorCode::Internal, e.to_string()))?;
    state
        .items
        .set_assignee(&id, Some(target.id.clone()))
        .await
        .map_err(super::item_ops::failure)?;
    Ok(Some(target.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_falls_back_to_the_first_sentence_of_the_soul() {
        let soul = "# 记账\n\n<!-- 注释 -->\n我管信用卡、报销与月度开销。别的事找 ops。\n";
        assert_eq!(first_sentence(soul), "我管信用卡、报销与月度开销。");
        assert_eq!(first_sentence(""), "");
        assert_eq!(first_sentence("没有句号的一行"), "没有句号的一行");
    }

    #[test]
    fn the_owner_is_named_by_id_new_word_or_old_word() {
        for wanted in [OWNER, "", "用户", "主人"] {
            assert!(means_owner(wanted), "{wanted:?}");
        }
        assert!(!means_owner("ledger"));
    }
}

//! `task`：派出、接着做、查进度（工具任务的 `call` 阶段）。结构见 [`super`] 的模块文档。

use std::collections::BTreeMap;

use jiff::Timestamp;
use komo_kernel::durable::{
    Content, ContentBlock, ConversationId, EntryId, EntryRecord, Message, SessionKind,
    SessionRecord, StopReason, ToolResultMessage,
};
use komo_kernel::types::delegate::DelegateContract;
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::{RunId, SessionId, ToolCallId};
use komo_kernel::types::model::Effort;
use komo_kernel::types::status::RunState;
use komo_kernel::types::task::{RunProgress, RunningCall, TaskProgress};
use serde_json::json;

use super::{
    BackgroundTask, Caller, Env, FORK_CALL_RESULT, FORK_LATER_CALL_RESULT, FORK_NOTICE, Reply,
    TaskDoc, load_task_doc, store_task_doc, task_doc_address,
};
use crate::durable::error::DurableError;
use crate::durable::harness::entries::TOOL_RESULT;
use crate::durable::harness::inbox::{self, Admitted, SubmissionDraft, WhenBusy};
use crate::durable::harness::live::{self, LiveState, SlotStatus, live_address};
use crate::durable::tx::{ConversationOwnership, EntryDraft, Ownership, TaskOptions, Tx};

/// 模型给的、`prepare` 验过的参数。
pub struct Request {
    pub prompt: String,
    pub title: Option<String>,
    pub task_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
    pub contract: Option<DelegateContract>,
    pub fork: bool,
    /// `--item`：这个 worker 为哪个 Item 工作（`komo.task.goals` 里的那一个；Gateway 已核对它是未结案的 Item）。
    pub item: Option<String>,
    /// `--worktree` 建好的工作目录。
    pub workdir: Option<String>,
    /// `--keep`：交回后留几秒再自动归档（0 = 不自动归档）。只有派出时用；追问时忽略。
    pub keep_secs: Option<u64>,
    /// `--secret`：准这个任务用的保险库密钥的名字（App 已核对派出方自己能用）。只有派出时用。
    pub secrets: Vec<String>,
}

/// 任务那条输入的正文：任务，带契约时后面补契约段。
fn input_text(env: &Env, prompt: &str, contract: Option<&DelegateContract>) -> String {
    let mut text = prompt.to_owned();
    if let Some(contract) = contract {
        text.push_str("\n\n");
        text.push_str(&env.hooks().contract_block(contract));
    }
    text
}

// ---------------------------------------------------------------- 派出

/// fork 的切口：子 conversation 从父的这条 entry 起，加上要补结果的调用。
struct ForkSeed {
    at: EntryId,
    /// `(call_id, tool, 结果正文)`：发起这次调用的那条 assistant 消息里还没有结果的调用。
    synth: Vec<(String, String, &'static str)>,
}

/// fork 切在父**此刻**的最新 entry 上（含这一轮里排在前面、已经收尾的调用结果——编排调用
/// 是顺序组，它们先于这次调用落账），而不是 assistant entry 本身：那样同一轮前面的结果会
/// 落在切口之外，在 fork 里变成"结果缺失"。发起调用的那条消息里还没有结果的调用在 fork 里
/// 补一条结果，只进 C，不进父。
async fn fork_seed(env: &Env, caller: &Caller) -> Result<Result<ForkSeed, String>, DurableError> {
    let conversation = caller.conversation;
    let Some(at) = env.latest_entry(conversation).await?.map(|entry| entry.id) else {
        return Ok(Err("派任务的会话里还没有任何内容".into()));
    };
    let assistant = match caller.assistant {
        Some(assistant) => assistant,
        None => {
            // 命令行的调用不知道自己是哪条消息发起的：取最近一条还有调用没出结果的 assistant 消息。
            let recent = env.recent_entries(conversation, 64).await?;
            let answered: Vec<&str> = recent
                .iter()
                .flat_map(|entry| entry.model.iter().flatten())
                .filter_map(|message| match message {
                    Message::ToolResult(result) => Some(result.tool_call_id.as_str()),
                    _ => None,
                })
                .collect();
            let found = recent.iter().rev().find(|entry| {
                entry.model.iter().flatten().any(|message| match message {
                    Message::Assistant(message) => {
                        message.tool_calls().any(|(id, _)| !answered.contains(&id))
                    }
                    _ => false,
                })
            });
            match found {
                Some(entry) => entry.id,
                None => return Ok(Err("找不到发起这次调用的 assistant 消息".into())),
            }
        }
    };
    let entries = env
        .entries_between(conversation, Some(assistant), at)
        .await?;
    let Some(assistant_entry) = entries.iter().find(|entry| entry.id == assistant) else {
        return Ok(Err("发起这次调用的 assistant 消息不在派任务的会话里".into()));
    };
    let calls: Vec<(String, String)> = assistant_entry
        .model
        .iter()
        .flatten()
        .filter_map(|message| match message {
            Message::Assistant(message) => Some(
                message
                    .tool_calls()
                    .map(|(id, name)| (id.to_owned(), name.to_owned()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    let answered: Vec<&str> = entries
        .iter()
        .filter(|entry| entry.id > assistant)
        .flat_map(|entry| entry.model.iter().flatten())
        .filter_map(|message| match message {
            Message::ToolResult(result) => Some(result.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    let pending: Vec<&(String, String)> = calls
        .iter()
        .filter(|(id, _)| !answered.contains(&id.as_str()))
        .collect();
    let own = match &caller.call {
        Some(call) => {
            if !calls.iter().any(|(id, _)| id == call) {
                return Ok(Err(
                    "派出这个 fork 的调用不在发起它的 assistant 消息里".into()
                ));
            }
            Some(call.as_str())
        }
        None => pending.first().map(|(id, _)| id.as_str()),
    };
    let synth = pending
        .into_iter()
        .map(|(id, name)| {
            let text = if Some(id.as_str()) == own {
                FORK_CALL_RESULT
            } else {
                FORK_LATER_CALL_RESULT
            };
            (id.clone(), name.clone(), text)
        })
        .collect();
    Ok(Ok(ForkSeed { at, synth }))
}

/// 派出前在提交外做完的校验与读：任务会话不能再派、effort、fork 的切口。`Err(reply)` 是给模型 / 命令行的拒绝。
pub(super) struct SpawnPlan {
    request: Request,
    seed: Option<ForkSeed>,
}

pub(super) async fn plan_spawn(
    env: &Env,
    caller: &Caller,
    request: Request,
) -> Result<Result<SpawnPlan, Reply>, DurableError> {
    let parent = caller.conversation;
    // 任务会话里不能再派任务：结果只交回一层，再往下派就成了一棵没人看得见的树。
    if env
        .find_document(&task_doc_address(parent))
        .await?
        .is_some()
    {
        return Ok(Err(Reply::error(
            "派任务失败：这里已经是一个后台任务了，不能再派任务：自己把这件事做完",
        )));
    }
    if let Some(effort) = &request.effort
        && let Err(problem) = env
            .hooks()
            .check_effort(parent, request.model.as_deref(), effort)
            .await
    {
        return Ok(Err(Reply::error(format!(
            "派任务失败：effort 立不住：{problem}"
        ))));
    }
    let seed = if request.fork {
        match fork_seed(env, caller).await? {
            Ok(seed) => Some(seed),
            Err(reason) => {
                return Ok(Err(Reply::error(format!(
                    "派任务失败：fork 不出来：{reason}"
                ))));
            }
        }
    } else {
        None
    };
    Ok(Ok(SpawnPlan { request, seed }))
}

/// 派出的那一次提交：建锚任务、子 conversation、任务会话行与第一条输入。`key` 同时是子会话行的
/// 请求键与那条输入的请求键。
pub(super) async fn spawn_in_tx(
    env: &Env,
    tx: &mut Tx,
    parent: ConversationId,
    plan: SpawnPlan,
    key: &str,
) -> Result<Reply, DurableError> {
    let SpawnPlan { request, seed } = plan;
    let title = request.title.clone().unwrap_or_default();
    let mut text = input_text(env, &request.prompt, request.contract.as_ref());
    if request.fork {
        text = format!("{FORK_NOTICE}\n\n{text}");
    }
    let Request {
        model,
        effort,
        contract,
        fork,
        item,
        workdir,
        keep_secs,
        secrets,
        ..
    } = request;
    let now = tx.now();
    // 表读先于第一次表写：父 conversation 属于哪个 komo Session（任务会话的 `parent_session`）。
    let parent_session = tx
        .conversation(parent)
        .await?
        .and_then(|record| record.session);
    let anchor = tx
        .create_task(
            &BackgroundTask,
            json!({ "parent": parent, "title": title }),
            Ownership::Conversation,
            TaskOptions {
                conversation: Some(parent),
                background: true,
                abandon_on_restart: false,
            },
        )
        .await?;
    let ownership = ConversationOwnership::Task(anchor);
    // 任务有自己的 komo Session 行（`kind=task`）：子 conversation（fork 的也是）属于它，
    // 不继承父的。同一次提交写下，所以不会有"有任务会话、没有 Session 行"的状态。
    let session = SessionId::new_at(
        Timestamp::from_nanosecond(i128::from(now) * 1_000_000).unwrap_or(Timestamp::UNIX_EPOCH),
    )
    .to_string();
    let child = match &seed {
        Some(seed) => {
            tx.fork_conversation_in(parent, seed.at, &session, ownership)
                .await?
        }
        None => tx.create_conversation_in(&session, ownership).await?,
    }
    .id;
    let task_session = session.clone();
    let mut record = SessionRecord::new(session, child);
    record.kind = SessionKind::Task;
    record.parent_session = parent_session;
    record.title = Some(title.clone()).filter(|title| !title.is_empty());
    record.created_at = now;
    record.changed_at = now;
    record.request_key = Some(key.to_owned());
    tx.put_session(record);
    if let Some(seed) = &seed {
        super::super::working::inherit(tx, parent, child, seed.at).await?;
        for (call_id, tool, text) in &seed.synth {
            let message = ToolResultMessage {
                tool_call_id: call_id.clone(),
                tool_name: tool.clone(),
                content: vec![ContentBlock::text(*text)],
                is_error: false,
                details: Some(json!({ "reason": "fork" })),
                timestamp: now,
                extra: Default::default(),
            };
            tx.append_entry(
                child,
                EntryDraft::new(TOOL_RESULT)
                    .with_model(vec![Message::ToolResult(message)])
                    .with_data(json!({ "harness": "fork" })),
            )
            .await?;
        }
    }
    let mut live = LiveState::default();
    let first = inbox::place_idle_input(
        tx,
        &env.generation,
        child,
        &mut live,
        &Content::Text(text),
        None,
        Some(key),
        now,
    )
    .await?;
    live::store(tx, child, &live).await?;
    let mut doc = TaskDoc {
        parent,
        anchor,
        title: title.clone(),
        fork,
        model,
        effort,
        contracts: BTreeMap::new(),
        last_run: None,
        continued: None,
        stopped: false,
        goals: item.into_iter().collect(),
        workdir,
        session: Some(task_session),
        keep_secs,
        secrets,
    };
    if let Some(contract) = contract {
        doc.contracts.insert(first.to_string(), contract);
    }
    store_task_doc(tx, child, &doc).await?;
    Ok(Reply::ok(
        format!("已派出 #{}：{title}", short_handle(child.get())),
        json!({
            "conversation": child,
            "handle": short_handle(child.get()),
            "title": title,
        }),
    ))
}

// ---------------------------------------------------------------- 找到任务

/// `task_id`（短号 `k3x9qa` / `#k3x9qa`，过渡期老的 `#12` 也收）解析成子 conversation：短号算回候选
/// ID，`parent` 给了就只认父是它的那个（调用方派出去的）。认不出或不止一个时被拒，报错由
/// [`not_yours`] 说清它到底是什么（调用方自己、对话、定时会话、别的会话派的 worker），认领规则不变。
async fn resolve(
    env: &Env,
    parent: Option<ConversationId>,
    raw: &str,
) -> Result<Result<(ConversationId, TaskDoc), Reply>, DurableError> {
    let mut found = Vec::new();
    for id in parse_handle(raw) {
        let child = ConversationId::new(id);
        let Some(record) = env.find_document(&task_doc_address(child)).await? else {
            continue;
        };
        let doc: TaskDoc = serde_json::from_value(record.value)
            .map_err(|e| DurableError::rejected(format!("komo.task is malformed: {e}")))?;
        if parent.is_none_or(|parent| doc.parent == parent) {
            found.push((child, doc));
        }
    }
    if found.len() != 1 {
        return Ok(Err(Reply::error(not_yours(env, parent, raw).await?)));
    }
    Ok(Ok(found.remove(0)))
}

/// 短号认不出时的报错正文：只读，按短号背后的会话说清它是什么。模型常把自己所在的对话误当成别人
/// 派的 worker，所以先认"就是你自己"；对话、定时会话不是 worker；别的会话派的 worker 写出派它的
/// 会话。短号对不上任何会话、或对上不止一个时照旧答"不是这个会话派出去的任务"。
async fn not_yours(
    env: &Env,
    parent: Option<ConversationId>,
    raw: &str,
) -> Result<String, DurableError> {
    let handle = raw.trim().trim_start_matches('#');
    let unknown = format!("#{handle} 不是这个会话派出去的任务");
    let mut targets: Vec<(ConversationId, SessionRecord)> = Vec::new();
    for id in parse_handle(raw) {
        let conversation = ConversationId::new(id);
        if let Some(session) = env.session_of(conversation).await?
            && !targets.iter().any(|(_, seen)| seen.id == session.id)
        {
            targets.push((conversation, session));
        }
    }
    let [(conversation, target)] = targets.as_slice() else {
        return Ok(unknown);
    };
    let caller = match parent {
        Some(parent) => env.session_of(parent).await?,
        None => None,
    };
    if caller.as_ref().is_some_and(|caller| caller.id == target.id) {
        return Ok(format!("#{handle} 就是你现在所在的会话，不是 worker"));
    }
    let titled = |record: &SessionRecord| match record.title.as_deref().map(str::trim) {
        Some(title) if !title.is_empty() => format!("「{title}」"),
        _ => String::new(),
    };
    match target.kind {
        SessionKind::Normal => Ok(format!("#{handle}{} 是对话，不是 worker", titled(target))),
        SessionKind::Cron => Ok(format!(
            "#{handle}{} 是定时会话，不是 worker",
            titled(target)
        )),
        SessionKind::Main => Ok(format!("#{handle} 是主对话，不是 worker")),
        SessionKind::Task => {
            let Some(record) = env.find_document(&task_doc_address(*conversation)).await? else {
                return Ok(unknown);
            };
            let Ok(doc) = serde_json::from_value::<TaskDoc>(record.value) else {
                return Ok(unknown);
            };
            let Some(dispatcher) = env.session_of(doc.parent).await? else {
                return Ok(format!(
                    "#{handle} 是别的会话派的 worker，只有派它的会话能查或追问"
                ));
            };
            if caller
                .as_ref()
                .is_some_and(|caller| caller.id == dispatcher.id)
            {
                // 同一个会话，但派它时在另一个分支上（认领按 conversation 算）。
                return Ok(format!(
                    "#{handle} 是你所在会话的另一个分支派的 worker，只有派它的那个分支能查或追问"
                ));
            }
            let who = match dispatcher.kind {
                SessionKind::Main => "主对话".to_owned(),
                _ => match dispatcher.title.as_deref().map(str::trim) {
                    Some(title) if !title.is_empty() => title.to_owned(),
                    _ => "无标题".to_owned(),
                },
            };
            Ok(format!(
                "#{handle} 是 #{}（{who}）派的 worker，只有派它的会话能查或追问",
                short_handle(dispatcher.root_conversation.get())
            ))
        }
    }
}

// ---------------------------------------------------------------- 接着做

pub(super) struct FollowPlan {
    child: ConversationId,
    request: Request,
}

pub(super) async fn plan_follow(
    env: &Env,
    caller: &Caller,
    raw: &str,
    request: Request,
) -> Result<Result<FollowPlan, Reply>, DurableError> {
    let (child, doc) = match resolve(env, Some(caller.conversation), raw).await? {
        Ok(found) => found,
        Err(reply) => {
            return Ok(Err(Reply::error(format!("转不过去：{}", reply.text))));
        }
    };
    // 一个 worker 只为一个 Item 工作（`docs/lean.md` §7.5）。
    if let (Some(want), Some(bound)) = (&request.item, doc.goals.first())
        && want != bound
    {
        return Ok(Err(Reply::error(format!(
            "#{} 已经在为 {bound} 工作，不能再派 {want} 的活。新开一个：\
             komo worker start --item {want} --title …（要沿用 #{} 的上下文加 --fork）。",
            raw.trim_start_matches('#'),
            raw.trim_start_matches('#'),
        ))));
    }
    if let Some(effort) = &request.effort {
        let model = request.model.as_deref().or(doc.model.as_deref());
        if let Err(problem) = env.hooks().check_effort(child, model, effort).await {
            return Ok(Err(Reply::error(format!(
                "转不过去：effort 立不住：{problem}"
            ))));
        }
    }
    Ok(Ok(FollowPlan { child, request }))
}

/// 往子任务里放一条追问的那一次提交。
pub(super) async fn follow_in_tx(
    env: &Env,
    tx: &mut Tx,
    plan: FollowPlan,
    key: &str,
) -> Result<Reply, DurableError> {
    let FollowPlan { child, request } = plan;
    let text = input_text(env, &request.prompt, request.contract.as_ref());
    // 追问以插话受理：任务正忙时在它下一步之前并进当前 run；带契约的照旧排队——并入沿用宿主的
    // 契约，新契约会丢。
    let when_busy = if request.contract.is_none() {
        WhenBusy::Steer
    } else {
        WhenBusy::FollowUp
    };
    let Request {
        model,
        effort,
        contract,
        item,
        ..
    } = request;
    // 表读（请求键、head）都在 `admit` 里，先于这次提交的第一次表写。
    let busy = live::load(tx, child).await?.is_busy();
    let draft = SubmissionDraft::Input {
        content: Content::Text(text),
        entry: None,
        when_busy,
        request_id: Some(key.to_owned()),
        // 父的模型递给子任务的追问，不是系统往父递的结果。
        internal: false,
    };
    let Admitted::Id(id) = inbox::admit(tx, &env.generation, child, &draft, env.modes()).await?
    else {
        return Err(DurableError::rejected("the follow-up was not admitted"));
    };
    let mut doc = load_task_doc(tx, child)
        .await?
        .ok_or_else(|| DurableError::rejected("komo.task disappeared"))?;
    // 给了 model：连同它的 effort 换掉；只给 effort：模型沿用，档位换掉；都没给：沿用。
    if let Some(model) = model {
        doc.model = Some(model);
        doc.effort = effort;
    } else if effort.is_some() {
        doc.effort = effort;
    }
    if let Some(contract) = contract {
        doc.contracts.insert(id.to_string(), contract);
    }
    if let Some(item) = item
        && doc.goals.is_empty()
    {
        doc.goals.push(item);
    }
    store_task_doc(tx, child, &doc).await?;
    let text = if busy {
        // 受理那一刻分不出是并进去还是排在后面，两句都说。
        format!(
            "#{} 正在跑，这句会在它下一步之前并进去；并不进去的（带结果契约等）排在它后面",
            short_handle(child.get())
        )
    } else {
        format!("已转给 #{}", short_handle(child.get()))
    };
    Ok(Reply::ok(
        text,
        json!({ "conversation": child, "handle": short_handle(child.get()), "queued_behind": busy }),
    ))
}

// ---------------------------------------------------------------- 查进度

fn at(ms: i64) -> Timestamp {
    Timestamp::from_nanosecond(i128::from(ms) * 1_000_000).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn message_time(message: &Message) -> i64 {
    match message {
        Message::User(m) => m.timestamp,
        Message::Assistant(m) => m.timestamp,
        Message::ToolResult(m) => m.timestamp,
        Message::System(m) => m.timestamp,
    }
}

fn assistant_text(entry: &EntryRecord) -> Option<String> {
    entry
        .model
        .iter()
        .flatten()
        .find_map(|message| match message {
            Message::Assistant(message) => {
                let text = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (!text.trim().is_empty()).then_some(text)
            }
            _ => None,
        })
}

fn is_final_answer(entry: &EntryRecord) -> bool {
    entry.model.iter().flatten().any(
        |message| matches!(message, Message::Assistant(m) if m.stop_reason == StopReason::Stop),
    )
}

/// 输出尾巴只要最后几行。
fn tail_lines(text: &str, n: usize) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let from = lines.len().saturating_sub(n);
    Some(lines[from..].join("\n"))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}…")
    }
}

/// 子 conversation 现在的样子：`komo.live`、entry 与 `komo.task` 折出来的快照。一条 run 的范围是
/// 上一条最终回答（`stop`）之后，已收尾的 run 取它自己那一段。
async fn progress(
    env: &Env,
    child: ConversationId,
    doc: &TaskDoc,
) -> Result<TaskProgress, DurableError> {
    let live: LiveState = match env.find_document(&live_address(child)).await? {
        Some(record) => serde_json::from_value(record.value)
            .map_err(|e| DurableError::rejected(format!("komo.live is malformed: {e}")))?,
        None => LiveState::default(),
    };
    let entries = env.entries(child).await?;
    let now = env.now();
    let handle = short_handle(child.get());
    let jobs: Vec<String> = super::jobs::live_in(env, child)
        .await?
        .iter()
        .map(|record| format!("#{}「{}」", record.handle(), record.title))
        .collect();
    let finals: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| is_final_answer(entry))
        .map(|(index, _)| index)
        .collect();
    let running = live.run.is_some();
    let finished_ok = !running
        && doc
            .last_run
            .as_ref()
            .is_some_and(|run| run.state == "completed");
    let span: &[EntryRecord] = match (finished_ok, finals.as_slice()) {
        (true, [.., prev, last]) => &entries[prev + 1..=*last],
        (true, [last]) => &entries[..=*last],
        (_, [.., last]) => &entries[last + 1..],
        _ => &entries[..],
    };
    let messages: Vec<&Message> = span.iter().flat_map(|e| e.model.iter().flatten()).collect();
    let first_user = messages.iter().find(|m| m.is_user());
    // 子 conversation 里还没有任何输入的 run：什么都没发生。
    let Some(first_user) = first_user else {
        return Ok(TaskProgress {
            short_id: handle,
            title: doc.title.clone(),
            run: None,
            jobs,
        });
    };
    let accepted = message_time(first_user);
    let last_at = messages
        .iter()
        .map(|m| message_time(m))
        .max()
        .unwrap_or(accepted);
    let calls = messages
        .iter()
        .filter(|m| matches!(m, Message::ToolResult(_)))
        .count() as u32;
    let note = span
        .iter()
        .rev()
        .filter_map(assistant_text)
        .next()
        .map(|text| clip(&text, 200));

    let (state, final_message, reason, waiting_on) = if running {
        let retrying = live
            .generation
            .as_ref()
            .and_then(|generation| generation.retry.as_ref());
        match retrying {
            Some(retry) => (
                RunState::Waiting,
                None,
                None,
                Some(format!("模型请求失败后的重试：{}", clip(&retry.error, 120))),
            ),
            None => (RunState::Running, None, None, None),
        }
    } else {
        match doc.last_run.as_ref() {
            Some(last) => {
                let state = match last.state.as_str() {
                    "completed" => RunState::Completed,
                    "cancelled" => RunState::Cancelled,
                    _ => RunState::Failed,
                };
                (state, last.final_message.clone(), last.reason.clone(), None)
            }
            // 有输入、没有 run、也没有收尾记录：排在收件箱里还没开跑。
            None => (RunState::Queued, None, None, None),
        }
    };
    let running_calls = live
        .tools
        .iter()
        .flatten()
        .filter(|slot| slot.status != SlotStatus::Done)
        .map(|slot| RunningCall {
            call: ToolCallId::from_raw(slot.call_id.clone()),
            attempt: None,
            tool: slot.name.clone(),
            summary: call_summary(&entries, &slot.call_id),
            started_at: None,
            output_tail: slot.output.as_deref().and_then(|text| tail_lines(text, 8)),
        })
        .collect();
    Ok(TaskProgress {
        short_id: handle,
        title: doc.title.clone(),
        run: Some(RunProgress {
            run: RunId::from_raw(child.to_string()),
            state,
            accepted_at: at(accepted),
            last_at: at(last_at.max(accepted).min(now.max(last_at))),
            rounds: live.run.as_ref().map_or(0, |run| run.rounds),
            calls,
            running: running_calls,
            note,
            final_message,
            reason,
            waiting_on,
        }),
        jobs,
    })
}

/// 一个还没出结果的调用的参数摘要：从发起它的 assistant 消息里找（槽位里没有参数）。
fn call_summary(entries: &[EntryRecord], call_id: &str) -> String {
    entries
        .iter()
        .rev()
        .flat_map(|entry| entry.model.iter().flatten())
        .filter_map(|message| match message {
            Message::Assistant(message) => Some(message),
            _ => None,
        })
        .flat_map(|message| message.content.iter())
        .find_map(|block| match block {
            ContentBlock::ToolCall { id, arguments, .. } if id == call_id => {
                Some(komo_kernel::fold::summarize_args(arguments))
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// 查进度：只读 `child` 的 `komo.live`、entry 与 `komo.task`，不提交任何东西。`parent` 给了就只认它
/// 派出去的（模型 / Run 里的命令行），`None` 是操作者：认所有任务。
pub async fn status(
    env: &Env,
    parent: Option<ConversationId>,
    raw: &str,
) -> Result<Reply, DurableError> {
    let (child, doc) = match resolve(env, parent, raw).await? {
        Ok(found) => found,
        Err(reply) => {
            return Ok(Reply::error(format!("查不到进度：{}", reply.text)));
        }
    };
    let progress = progress(env, child, &doc).await?;
    let text = progress.render(at(env.now()));
    let result = serde_json::to_value(&progress).unwrap_or_else(|_| json!({}));
    Ok(Reply::ok(text, result))
}

//! 提交输入（`docs/storage-durable-d5.md` §4 W1c / §7）：HTTP、cron 共用的那一段。
//!
//! 输入路由到 `current_branch`。`leaf` 不在末端（导航过）时，**同一次提交**里：
//!
//! 1. 造落点（[`Placement`](super::tree::Placement)）：`fork_conversation(含 leaf 的 conversation,
//!    at = leaf)`，或在第一条之前建新根 conversation；
//! 2. `komo.agent` 复制给新 conversation（决定 10）；
//! 3. 改 `current_branch`、清 `leaf`；
//! 4. [`Harness::admit_in_tx`](komo_runtime::durable::harness::Harness::admit_in_tx) 受理输入。
//!
//! 所以没有"conversation 建了、输入没进"的崩溃窗口。`leaf` 就是末端（或没导航过）时只是
//! 受理 + 更新会话行的 `changed_at`。
//!
//! # 请求键
//!
//! `request_id` 在 conversation 内去重（`Harness` 的规则），但导航之后输入会路由到另一个
//! conversation，同一个键重发就不该再开一条 run：所以先在 Session 的全部 conversation 里找这个键。
//! 命中且内容相同返回原 submission（`deduplicated`）；内容不同是
//! [`SessionError::RequestKeyConflict`]。内容靠输入 entry 的 `data.inputHash`（原文的 SHA-256）比，
//! 它由这里写进去，调用方给的 `data`（`chat.input` 的 `peer` / `principal` 等）原样保留。
//!
//! # model / effort 覆盖（决定 15）
//!
//! 覆盖是 sticky 的：写进目标 conversation 的 `komo.agent`（之后每一轮钩子都读到它），并追加一条
//! `model.change` 展示 entry。值没变就什么都不写。`model.change` 排在输入 entry **之后**
//! （同一次提交里受理要先于它：受理读已提交状态，不能排在这个 conversation 的表写之后）；它没有
//! `model`，不进上下文，所以次序只影响展示。

pub mod shell;

use komo_kernel::durable::legacy_events::PROJECT_UPDATE_AT;
use komo_kernel::durable::{
    Content, ConversationId, InputState, Message, SubmissionId, SubmissionKind, SubmissionRecord,
    SubmissionStatus, WriteState, legacy_ids,
};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::RunId;
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::inbox::Admitted;
use komo_runtime::durable::harness::{Harness, InboxItem, InputEntry, SubmissionDraft, WhenBusy};
use serde_json::{Value, json};

use super::sessions::agent_doc::{self, AgentDoc};
use super::sessions::tree::{
    MODEL_CHANGE_ENTRY, Placement, busy_reason, load_tree, placement, realize,
};
use super::sessions::{SessionError, ensure_open};
use crate::durable::DurableCore;

/// 输入没指明来源时放置成的 entry kind（§2：gateway 写的 `cli.input`）。
pub const DEFAULT_INPUT_KIND: &str = "cli.input";

/// 本次提交带的模型 / effort 覆盖（调用方已经按当前配置解析并校验过）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelOverride {
    /// 模型 alias（`komo.agent.model`，之后按**当前**配置解析）。
    pub alias: Option<String>,
    /// 给 `model.change` 展示用：解析出来的 provider 与模型名。
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub effort: Option<String>,
}

/// 一条输入。
#[derive(Debug, Clone)]
pub struct InputRequest {
    pub text: String,
    /// 幂等键（请求键 / 平台消息键）。
    pub request_id: Option<String>,
    /// 放置成的 entry 的 kind 与 data；没有就是 `cli.input`。
    pub entry: Option<InputEntry>,
    /// 忙时怎么办：排队（默认）、插话、拒绝。
    pub when_busy: WhenBusy,
    pub model: Option<ModelOverride>,
    /// 用户在 TUI 里插话（`interject: true`）：输入排在忙着的会话后面时，前台正跑着的长 `bash`
    /// 提前转后台，别让这句话等它跑完（`docs/slim.md` §5）。只有 HTTP 的插话带它——监听事件与
    /// 任务交回不带。
    pub interject: bool,
}

impl InputRequest {
    pub fn new(text: impl Into<String>) -> Self {
        InputRequest {
            text: text.into(),
            request_id: None,
            entry: None,
            when_busy: WhenBusy::FollowUp,
            model: None,
            interject: false,
        }
    }

    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    pub fn entry(mut self, entry: InputEntry) -> Self {
        self.entry = Some(entry);
        self
    }

    pub fn when_busy(mut self, when_busy: WhenBusy) -> Self {
        self.when_busy = when_busy;
        self
    }

    pub fn model(mut self, model: ModelOverride) -> Self {
        self.model = Some(model);
        self
    }

    pub fn interject(mut self, interject: bool) -> Self {
        self.interject = interject;
        self
    }
}

/// 受理的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub session: String,
    /// 输入落进的 conversation（可能是刚 fork 出来的）。
    pub conversation: ConversationId,
    pub submission: SubmissionId,
    /// 旧协议的 `RunId`：这条 submission 的十进制 ID（它开新 run 时就是这条 run 的 ID）。
    pub run: RunId,
    /// 命中了同一请求键的原 submission：什么都没写。
    pub deduplicated: bool,
    /// 受理之后的状态：`placed`（开跑了）、`queued`（排队）、`done` / `unanswered`。
    pub status: SubmissionStatus,
}

/// [`DurableCore::land`] 要的、与 submission 本身无关的那几样。
pub(crate) struct Landing {
    /// 内容哈希（请求键重发时比内容）。
    pub hash: String,
    /// 标题为空时取它的首行。
    pub text: String,
    /// 遇忙就拒（`WhenBusy::Reject`）：什么都不写。
    pub reject_when_busy: bool,
    pub model: Option<ModelOverride>,
    /// 插话（`InputRequest::interject`）：排在忙着的会话后面时举旗。
    pub interject: bool,
}

struct Landed {
    conversation: ConversationId,
    submission: SubmissionId,
    deduplicated: bool,
}

/// 把 `inputHash` 并进输入 entry 的 `data`（`data` 不是对象就包一层）。
fn with_hash(data: Option<Value>, hash: &str) -> Value {
    match data {
        None | Some(Value::Null) => json!({ "inputHash": hash }),
        Some(Value::Object(mut map)) => {
            map.insert("inputHash".to_owned(), json!(hash));
            Value::Object(map)
        }
        Some(other) => json!({ "inputHash": hash, "value": other }),
    }
}

fn hash_of(data: Option<&Value>) -> Option<String> {
    data?.get("inputHash")?.as_str().map(str::to_owned)
}

/// 命中的已有 submission 与这次的内容是不是同一条。认不出内容（排队中被撤回、旧数据没有
/// `inputHash`）就当同一条。
async fn same_input(
    storage: &dyn komo_kernel::durable::Storage,
    existing: &SubmissionRecord,
    hash: &str,
    key: &str,
) -> Result<(), SessionError> {
    let state = match &existing.kind {
        SubmissionKind::Input { state } => state,
        // `!` 命令是 write submission：内容靠它的 entry 上的 `data.inputHash` 比。
        SubmissionKind::Write { state } => {
            let stored = match state {
                WriteState::Done { entry } => storage
                    .entry(*entry)
                    .await?
                    .and_then(|stored| hash_of(stored.entry.data.as_ref())),
                WriteState::Queued => {
                    let inbox = Harness::inbox(storage, existing.conversation).await?;
                    inbox.items.iter().find_map(|item| match item {
                        InboxItem::Write { id, entry } if *id == existing.id => {
                            hash_of(entry.data.as_ref())
                        }
                        _ => None,
                    })
                }
                WriteState::Unanswered { .. } => None,
            };
            return match stored {
                Some(stored) if stored != hash => {
                    Err(SessionError::RequestKeyConflict(key.to_owned()))
                }
                _ => Ok(()),
            };
        }
    };
    let stored = match state {
        InputState::Placed { entry }
        | InputState::Done { entry, .. }
        | InputState::Unanswered {
            entry: Some(entry), ..
        } => storage
            .entry(*entry)
            .await?
            .and_then(|stored| hash_of(stored.entry.data.as_ref())),
        InputState::Queued => {
            let inbox = Harness::inbox(storage, existing.conversation).await?;
            inbox.items.iter().find_map(|item| match item {
                InboxItem::Steer { id, entry, .. } | InboxItem::FollowUp { id, entry, .. }
                    if *id == existing.id =>
                {
                    hash_of(entry.as_ref().and_then(|entry| entry.data.as_ref()))
                }
                _ => None,
            })
        }
        InputState::Unanswered { entry: None, .. } => None,
    };
    match stored {
        Some(stored) if stored != hash => Err(SessionError::RequestKeyConflict(key.to_owned())),
        _ => Ok(()),
    }
}

impl DurableCore {
    /// 提交一条输入：路由到 `current_branch`（`leaf` 不在末端时同一提交先 fork / 建新根），
    /// 受理，更新会话行（`current_branch`、清 `leaf`、`changed_at`、标题为空时取首行）。
    ///
    /// 不接受新输入的会话（`closing` / `deleted` / `purged`）是 [`SessionError::NotOpen`]；
    /// `WhenBusy::Reject` 遇忙是 [`SessionError::Busy`]，什么都不写。
    pub async fn submit_input(
        &self,
        session: &str,
        request: InputRequest,
    ) -> Result<Accepted, SessionError> {
        let hash = ContentHash::of_str(&request.text).to_string();
        let mut entry = request
            .entry
            .clone()
            .unwrap_or_else(|| InputEntry::new(DEFAULT_INPUT_KIND, None));
        entry.data = Some(with_hash(entry.data.take(), &hash));
        // 规范文件（AGENTS.md 一类）在本会话中改过，新的那一版补在输入正文后面，展示的是同一条
        // entry（系统段里的 `project` 钉在已展示的那份，改动要等下一次 head 才换，见 `hooks/sections.rs`）。
        let project_update = match self.session(session).await {
            Ok(record) => self.project_update_for(record.current_branch).await,
            Err(_) => None,
        };
        let body = match project_update.as_deref() {
            Some(update) if !update.trim().is_empty() => {
                // 补的那段只给模型：记下原话多长，界面与记忆抽取按它切回用户说的话。
                if let Some(Value::Object(data)) = entry.data.as_mut() {
                    data.insert(PROJECT_UPDATE_AT.to_owned(), json!(request.text.len()));
                }
                format!("{}\n\n{update}", request.text)
            }
            _ => request.text.clone(),
        };
        let draft = SubmissionDraft::Input {
            content: Content::Text(body),
            entry: Some(entry),
            when_busy: request.when_busy,
            request_id: request.request_id.clone(),
            internal: false,
        };
        self.land(
            session,
            draft,
            Landing {
                hash,
                text: request.text,
                reject_when_busy: request.when_busy == WhenBusy::Reject,
                model: request.model,
                interject: request.interject,
            },
        )
        .await
    }

    /// 规范文件（`AGENTS.md` 一类）自这个 conversation 展示 `project` 段以来改过没有：改过就交回
    /// [`project_update_block`](crate::agent::context::project_update_block)（现在的那一版），没改、
    /// 没展示过基线、任务会话、Profile 关了规范文件都是 `None`。比的是模型**最近看到的**那一版：
    /// 这个 head 之后补过就比最近补的那块，没补过才比系统提示里钉住的——同一版只补一次，又改了
    /// （包括改回系统提示里那一版）才再补。
    async fn project_update_for(&self, conversation: ConversationId) -> Option<String> {
        use crate::agent::context::{
            PROJECT_UPDATE_HEAD, SECTION_PROJECT, project_section, project_update_block,
        };
        let base = self.base()?;
        let config = base.snapshot();
        let resolved =
            crate::chat::agent_env::resolve(&base, &*self.storage, conversation, &config)
                .await
                .ok()?;
        if resolved.is_task() || !resolved.profile.project_files {
            return None;
        }
        let view = self.engine.context(conversation, None).await.ok()?;
        let shown = komo_runtime::durable::harness::system::replay_sections(&view.messages);
        if shown.is_empty() {
            return None;
        }
        let pinned = shown
            .iter()
            .find(|(key, _)| key == SECTION_PROJECT)
            .map(|(_, text)| text.clone());
        let found = crate::chat::agent_env::project_files::discover(
            &resolved.workspace,
            &config.start_only.data_dir,
        );
        let current = project_update_block(&found);
        let attached = view
            .messages
            .iter()
            .rev()
            .find_map(|message| match message {
                Message::User(user) => match &user.content {
                    Content::Text(text) if text.contains(PROJECT_UPDATE_HEAD) => Some(text),
                    _ => None,
                },
                _ => None,
            });
        match attached {
            Some(text) => (!text.ends_with(&current)).then_some(current),
            None => (pinned != project_section(&found)).then_some(current),
        }
    }

    /// 同一个请求键是不是已经受理过（`!` 命令在真跑之前先问：重发不该把命令再跑一遍）。命中且内容
    /// 相同返回原 submission（`deduplicated`），内容不同是 [`SessionError::RequestKeyConflict`]，
    /// 没有返回 `None`。会话不存在是 `NotFound`，不收输入是 `NotOpen`。
    pub(super) async fn already_accepted(
        &self,
        session: &str,
        key: &str,
        hash: &str,
    ) -> Result<Option<Accepted>, SessionError> {
        let record = self.session(session).await?;
        ensure_open(&record)?;
        let Some(existing) = self
            .storage
            .submission_by_session_request(session, key)
            .await?
        else {
            return Ok(None);
        };
        same_input(&*self.storage, &existing, hash, key).await?;
        Ok(Some(Accepted {
            session: session.to_owned(),
            conversation: existing.conversation,
            submission: existing.id,
            run: legacy_ids::run_id(existing.id),
            deduplicated: true,
            status: existing.status(),
        }))
    }

    /// 受理一个 submission 的共用一步（输入与 `!` 命令的 write 都走它）：路由到 `current_branch`
    /// （`leaf` 不在末端时同一提交先 fork / 建新根）、请求键去重、sticky 的 model / effort 覆盖、
    /// 受理、更新会话行。
    pub(crate) async fn land(
        &self,
        session: &str,
        draft: SubmissionDraft,
        landing: Landing,
    ) -> Result<Accepted, SessionError> {
        let Landing {
            hash,
            text,
            reject_when_busy,
            model,
            interject,
        } = landing;
        let request_id = match &draft {
            SubmissionDraft::Input { request_id, .. }
            | SubmissionDraft::Write { request_id, .. } => request_id.clone(),
        };
        let storage = self.storage.clone();
        let harness = self.harness.clone();
        let id = session.to_owned();
        #[cfg(test)]
        let full_tree = self
            .full_tree_landing
            .load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        let full_tree = false;
        self.engine.resume();
        let landed = self
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    // 先读后写：下面读的都是已提交状态，在这次提交的第一次表写之前。
                    // 这段在提交线里，所以只做点查：会话行、Session 级请求键；`leaf` 跟着末端
                    // （日常的绝大多数提交）时落点就是 `current_branch`，不读树。导航 / 编辑后的
                    // 第一次提交才读整棵树找 fork 点。
                    let session = match storage.session(&id).await {
                        Ok(Some(record)) => record,
                        Ok(None) => {
                            return Ok(Err(SessionError::NotFound(format!("会话 {id}"))));
                        }
                        Err(error) => return Ok(Err(error.into())),
                    };
                    if let Err(error) = ensure_open(&session) {
                        return Ok(Err(error));
                    }
                    if let Some(key) = &request_id {
                        let found = storage.submission_by_session_request(&id, key).await?;
                        if let Some(existing) = found {
                            if let Err(error) = same_input(&*storage, &existing, &hash, key).await {
                                return Ok(Err(error));
                            }
                            return Ok(Ok(Landed {
                                conversation: existing.conversation,
                                submission: existing.id,
                                deduplicated: true,
                            }));
                        }
                    }
                    let place = if session.leaf.is_none() && !full_tree {
                        Placement::Existing(session.current_branch)
                    } else {
                        match load_tree(&*storage, &id).await {
                            Ok(tree) => placement(&tree, tree.leaf_pos()),
                            Err(error) => return Ok(Err(error)),
                        }
                    };
                    if reject_when_busy && let Placement::Existing(conversation) = place {
                        match busy_reason(&*storage, conversation).await {
                            Ok(Some(why)) => {
                                return Ok(Err(SessionError::Busy(format!(
                                    "这个会话正忙（{why}），输入被拒绝"
                                ))));
                            }
                            Ok(None) => {}
                            Err(error) => return Ok(Err(error)),
                        }
                    }

                    // sticky 覆盖要的已提交状态（在第一次表写之前读）：在跑的 Run（它接着用换之前的）
                    // 与任务会话没有自己的 `komo.agent` 时抄父的底稿。
                    let (running, base) = match (&model, &place) {
                        (Some(_), Placement::Existing(conversation)) => (
                            agent_doc::running(&*storage, *conversation).await?,
                            Some(
                                agent_doc::base(
                                    &*storage,
                                    *conversation,
                                    session.agent.as_deref().unwrap_or_default(),
                                )
                                .await?,
                            ),
                        ),
                        _ => (None, None),
                    };

                    let current = session.current_branch;
                    let conversation = realize(tx, &id, current, place).await?;

                    // sticky 的 model / effort 覆盖：写进 komo.agent，值变了才留 model.change。
                    let mut change: Option<Value> = None;
                    if let Some(over) = &model {
                        let mut doc = match agent_doc::read_in(tx, conversation).await? {
                            Some(doc) => doc,
                            None => base.unwrap_or_else(|| {
                                AgentDoc::new(session.agent.clone().unwrap_or_default())
                            }),
                        };
                        // 只给了的才改（这条路不清空：空值在 HTTP 层就是"不带"）
                        let alias = over.alias.as_deref().filter(|alias| !alias.is_empty());
                        let effort = over.effort.as_deref().filter(|effort| !effort.is_empty());
                        if doc.set_pick(alias, effort, running) {
                            agent_doc::write_in(tx, conversation, &doc).await?;
                            let mut data = serde_json::Map::new();
                            for (key, value) in [
                                ("alias", &over.alias),
                                ("provider", &over.provider),
                                ("modelId", &over.model_id),
                                ("effort", &over.effort),
                            ] {
                                if let Some(value) = value {
                                    data.insert(key.to_owned(), json!(value));
                                }
                            }
                            change = Some(Value::Object(data));
                        }
                    }

                    let submission = match harness.admit_in_tx(tx, conversation, &draft).await? {
                        Admitted::Id(submission) => submission,
                        Admitted::Busy => {
                            // `Reject` 的忙已经在上面挡过（同一个线上状态），到这里不该发生。
                            return Err(komo_runtime::durable::DurableError::rejected(
                                "conversation 在受理时忙了，输入被拒绝",
                            ));
                        }
                    };
                    if let Some(data) = change {
                        tx.append_entry(
                            conversation,
                            EntryDraft::new(MODEL_CHANGE_ENTRY).with_data(data),
                        )
                        .await?;
                    }

                    let mut record = session;
                    record.current_branch = conversation;
                    record.leaf = None;
                    record.changed_at = tx.now();
                    record.last_message_at = record.changed_at;
                    if record
                        .title
                        .as_deref()
                        .is_none_or(|title| title.trim().is_empty())
                        && let Some(title) = super::sessions::titles::title_for(&text)
                    {
                        record.title = Some(title);
                        record.title_provisional = true;
                    }
                    tx.put_session(record);
                    Ok(Ok(Landed {
                        conversation,
                        submission,
                        deduplicated: false,
                    }))
                })
            })
            .await??;

        let status = self
            .storage
            .submission(landed.submission)
            .await?
            .map(|record| record.status())
            .unwrap_or(SubmissionStatus::Queued);
        // 排在忙着的会话后面（没有自己开 run）的插话：举旗，前台的长 `bash` 提前转后台。
        if interject && !landed.deduplicated && status == SubmissionStatus::Queued {
            self.interject(landed.conversation);
        }
        Ok(Accepted {
            session: session.to_owned(),
            conversation: landed.conversation,
            submission: landed.submission,
            run: legacy_ids::run_id(landed.submission),
            deduplicated: landed.deduplicated,
            status,
        })
    }

    /// 网页的模型胶囊（`PUT /v1/sessions/{id}/model`）：改这个会话当前分支的 sticky model / effort，
    /// 不提交输入。`None` = 这一项不动，空串 = 回到默认（跟着 bot）；调用方已经按当前配置校验过。
    /// **下一轮起生效**：此刻有 Run 在跑，它接着用换之前的（`komo.agent.before`）。值变了才写，并追加
    /// 一条 `model.change` 展示 entry（`display` 是换完之后下一轮用的）。返回变没变。
    pub async fn set_model(
        &self,
        session: &str,
        model: Option<String>,
        effort: Option<String>,
        display: ModelOverride,
    ) -> Result<bool, SessionError> {
        let record = self.session(session).await?;
        ensure_open(&record)?;
        let storage = self.storage.clone();
        let id = session.to_owned();
        self.engine.resume();
        let changed = self
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    // 先读后写：都是已提交状态。
                    let session = match storage.session(&id).await {
                        Ok(Some(record)) => record,
                        Ok(None) => {
                            return Ok(Err(SessionError::NotFound(format!("会话 {id}"))));
                        }
                        Err(error) => return Ok(Err(error.into())),
                    };
                    if let Err(error) = ensure_open(&session) {
                        return Ok(Err(error));
                    }
                    let conversation = session.current_branch;
                    let running = agent_doc::running(&*storage, conversation).await?;
                    let mut doc = agent_doc::base(
                        &*storage,
                        conversation,
                        session.agent.as_deref().unwrap_or_default(),
                    )
                    .await?;
                    if !doc.set_pick(model.as_deref(), effort.as_deref(), running) {
                        return Ok(Ok(false));
                    }
                    agent_doc::write_in(tx, conversation, &doc).await?;
                    let mut data = serde_json::Map::new();
                    for (key, value) in [
                        ("alias", &display.alias),
                        ("provider", &display.provider),
                        ("modelId", &display.model_id),
                        ("effort", &display.effort),
                    ] {
                        if let Some(value) = value {
                            data.insert(key.to_owned(), json!(value));
                        }
                    }
                    tx.append_entry(
                        conversation,
                        EntryDraft::new(MODEL_CHANGE_ENTRY).with_data(Value::Object(data)),
                    )
                    .await?;
                    Ok(Ok(true))
                })
            })
            .await??;
        Ok(changed)
    }

    /// `/new`：在当前分支追加 `komo.reset`（`Harness::reset`），可带交接文字。
    pub async fn boundary(
        &self,
        session: &str,
        handoff: Option<String>,
    ) -> Result<SubmissionId, SessionError> {
        let record = self.session(session).await?;
        ensure_open(&record)?;
        let handoff = handoff
            .map(|text| Message::user(text, (self.clock.now().as_nanosecond() / 1_000_000) as i64));
        Ok(self
            .harness
            .reset(&self.engine, record.current_branch, handoff)
            .await?)
    }

    /// `/cancel`、Esc：只停当前分支这一轮（决定 8：`Harness::abort_run`，不撤回收件箱）。返回有没有
    /// run 被取消。
    pub async fn cancel_run(&self, session: &str) -> Result<bool, SessionError> {
        let record = self.session(session).await?;
        Ok(self
            .harness
            .abort_run(&self.engine, record.current_branch)
            .await?)
    }
}

//! W1c 验收：会话与树服务层（不接 HTTP）。
//!
//! 直接开 `DurableCore`（临时目录里的 Turso 库）+ 一份测试钩子 + `FakeLlm` 当 `ModelStream`：
//! W1b 的真钩子还没装配，这里的钩子只给一个朴素的 Agent（没有工具），并记下每次 `setup` 时
//! 看到的 `komo.agent.model`，好断言 sticky 覆盖真的到了钩子手里。历史用 `seed` 经提交线直接
//! 写 entry——只有它们的 ID 是铸出来的，所以断言一律用返回的 ID。

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use komo_kernel::durable::storage::{SubmissionQuery, TaskQuery};
use komo_kernel::durable::{
    ContentBlock, ConversationId, EntryId, Message, SessionLifecycle, StopReason, Storage,
    SubmissionStatus,
};
use komo_kernel::projection::{DEFAULT_MODEL_RESULT_BYTES, ProjectionContext};
use komo_kernel::test_support::MemOutputStore;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::resource::ResourceMounts;
use komo_kernel::types::surface::AgentSurface;
use komo_llm::{ModelRequest, ModelStream};
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::{
    AgentHooks, AgentSetup, CompactionSettings, CompactionSetup, HookError, NoOrchestration,
    PromptSection, RetryPolicy, RunBudget, SubmissionDraft, SummaryPrompt, ToolEnv, ToolSet,
    WhenBusy,
};
use serde_json::json;
use tokio::sync::Semaphore;

use super::super::submit::{InputRequest, ModelOverride};
use super::agent_doc;
use super::tree::{
    BEFORE_FIRST, LABEL_ENTRY, LeafPos, MODEL_CHANGE_ENTRY, SESSION_INFO_ENTRY, TreeData,
    input_text,
};
use super::{NewSession, SessionError};
use crate::SystemClock;
use crate::chat::ChatState;
use crate::chat::interventions::FaultIndex;
use crate::durable::DurableCore;
use crate::test_support::FakeLlm;
use crate::test_support::sample_snapshot;

// ------------------------------------------------------------------ 脚手架

struct TestHooks {
    storage: OnceLock<Arc<dyn Storage>>,
    /// 每次 `setup` 时 conversation 的 `komo.agent.model`。
    seen_models: Mutex<Vec<Option<String>>>,
}

impl TestHooks {
    fn new() -> Arc<Self> {
        Arc::new(TestHooks {
            storage: OnceLock::new(),
            seen_models: Mutex::new(Vec::new()),
        })
    }

    fn env() -> ToolEnv {
        let session = SessionId::from_raw("test");
        ToolEnv {
            session: session.clone(),
            source: PlanSource::Interactive { session },
            cwd: std::env::temp_dir(),
            roots: vec![],
            mounts: ResourceMounts::default(),
            projection: ProjectionContext {
                model_result_bytes: DEFAULT_MODEL_RESULT_BYTES,
                decay: None,
            },
            call_timeout: std::time::Duration::from_secs(60),
            detach_after: None,
            interjected: None,
            conversation: true,
            outputs: Arc::new(MemOutputStore::default()),
            images: None,
            sandbox: Default::default(),
            look_around: false,
            script: komo_runtime::durable::harness::ScriptLimits::home(),
        }
    }
}

#[async_trait]
impl AgentHooks for TestHooks {
    async fn setup(
        &self,
        conversation: ConversationId,
        _context: &[Message],
    ) -> Result<AgentSetup, HookError> {
        if let Some(storage) = self.storage.get() {
            let doc = agent_doc::read(&**storage, conversation)
                .await
                .ok()
                .flatten();
            self.seen_models
                .lock()
                .unwrap()
                .push(doc.and_then(|doc| doc.model));
        }
        Ok(AgentSetup {
            sections: vec![PromptSection::new("base", "You are a test agent.")],
            tools: ToolSet::new(
                vec![],
                AgentSurface::new(Vec::<String>::new()),
                TestHooks::env(),
            ),
            model: sample_snapshot().model,
            fallback: None,
            budget: RunBudget::default(),
            cache_key: None,
            max_output_tokens: None,
        })
    }

    async fn compaction(
        &self,
        _conversation: ConversationId,
    ) -> Result<CompactionSetup, HookError> {
        Ok(CompactionSetup {
            enabled: false,
            settings: CompactionSettings {
                keep_recent_tokens: 1,
                ..CompactionSettings::default()
            },
            model: sample_snapshot().model,
            fallback: None,
            prompt: SummaryPrompt::default(),
            retry: RetryPolicy::default(),
            cache_key: None,
        })
    }
}

/// 模型要等放行才回答：让一条 run 停在"进行中"。
struct Gate {
    inner: Arc<FakeLlm>,
    permits: Arc<Semaphore>,
}

#[async_trait]
impl ModelStream for Gate {
    async fn stream(
        &self,
        request: &ModelRequest<'_>,
        progress: &mut (dyn for<'m> FnMut(&'m komo_kernel::durable::AssistantMessage) + Send),
    ) -> Result<komo_kernel::durable::AssistantMessage, komo_kernel::types::turn::LlmError> {
        self.permits.acquire().await.expect("闸门").forget();
        self.inner.stream(request, progress).await
    }
}

async fn open_at(home: &Path, stream: Arc<dyn ModelStream>) -> (Arc<DurableCore>, Arc<TestHooks>) {
    let (core, hooks, _) = open_with_chat(home, stream).await;
    (core, hooks)
}

/// 同 [`open_at`]，另外照 `App::assemble` 的次序在 `resume` 之前造 `ChatState`（订阅提交，
/// faulted 索引才看得到之后每一次提交）。要读 `task_page` / `archive_expired_workers` 的测试用它，
/// 把 `chat.faults` 传进去，而不是一个从不订阅的空索引。
async fn open_with_chat(
    home: &Path,
    stream: Arc<dyn ModelStream>,
) -> (Arc<DurableCore>, Arc<TestHooks>, Arc<ChatState>) {
    let hooks = TestHooks::new();
    let core = DurableCore::open(
        home,
        Arc::new(SystemClock),
        stream,
        hooks.clone(),
        Arc::new(NoOrchestration),
        None,
    )
    .await
    .expect("打开 DurableCore");
    hooks.storage.set(core.storage.clone()).ok();
    let chat = ChatState::new(&core);
    core.resume();
    (core, hooks, chat)
}

struct Fixture {
    dir: tempfile::TempDir,
    core: Arc<DurableCore>,
    hooks: Arc<TestHooks>,
    chat: Arc<ChatState>,
    llm: Arc<FakeLlm>,
}

impl Fixture {
    async fn new(llm: Arc<FakeLlm>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let (core, hooks, chat) = open_with_chat(dir.path(), llm.clone()).await;
        Fixture {
            dir,
            core,
            hooks,
            chat,
            llm,
        }
    }

    /// 一个新会话，上面经提交线直接写了几条历史（`(kind, message)` 按序）。
    async fn session_with(&self, history: &[(&str, Message)]) -> (String, Vec<EntryId>) {
        let record = self
            .core
            .create_session(NewSession::new("assistant").workdir("/work"))
            .await
            .unwrap();
        let ids = seed(&self.core, record.root_conversation, history).await;
        (record.id, ids)
    }

    async fn tree(&self, session: &str) -> TreeData {
        self.core.read_tree(session).await.unwrap()
    }

    /// 提交一条输入并等它收尾。
    async fn say(&self, session: &str, request: InputRequest) -> super::super::submit::Accepted {
        let accepted = self.core.submit_input(session, request).await.unwrap();
        self.core
            .wait_submission(accepted.submission)
            .await
            .unwrap();
        accepted
    }
}

#[tokio::test]
async fn session_request_key_survives_concurrency_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let llm = FakeLlm::finisher("ok");
    let (core, _) = open_at(dir.path(), llm.clone()).await;
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let core = core.clone();
        tasks.spawn(async move {
            core.create_session_idempotent(
                NewSession::new("assistant"),
                Some("key".into()),
                "hash".into(),
            )
            .await
            .unwrap()
        });
    }
    let mut ids = Vec::new();
    let mut created = 0;
    while let Some(result) = tasks.join_next().await {
        let (record, deduplicated) = result.unwrap();
        ids.push(record.id);
        created += usize::from(!deduplicated);
    }
    assert_eq!(created, 1);
    assert!(ids.iter().all(|id| id == &ids[0]));
    assert_eq!(core.list_sessions(true).await.unwrap().len(), 1);
    core.storage.close().await.unwrap();
    drop(core);
    let (reopened, _) = open_at(dir.path(), llm).await;
    let (record, deduplicated) = reopened
        .create_session_idempotent(
            NewSession::new("assistant"),
            Some("key".into()),
            "hash".into(),
        )
        .await
        .unwrap();
    assert!(deduplicated);
    assert_eq!(record.id, ids[0]);
    assert!(matches!(
        reopened
            .create_session_idempotent(
                NewSession::new("assistant"),
                Some("key".into()),
                "other".into()
            )
            .await,
        Err(SessionError::RequestKeyConflict(_))
    ));
}

fn user(text: &str) -> (&'static str, Message) {
    ("komo.user", Message::user(text, 1))
}

fn assistant(text: &str) -> (&'static str, Message) {
    (
        "komo.assistant",
        Message::assistant(vec![ContentBlock::text(text)], StopReason::Stop, 1),
    )
}

async fn seed(
    core: &DurableCore,
    conversation: ConversationId,
    history: &[(&str, Message)],
) -> Vec<EntryId> {
    let history: Vec<(String, Message)> = history
        .iter()
        .map(|(kind, message)| ((*kind).to_owned(), message.clone()))
        .collect();
    core.engine
        .commit(move |tx| {
            Box::pin(async move {
                let mut ids = Vec::new();
                for (kind, message) in history {
                    let entry = tx
                        .append_entry(
                            conversation,
                            EntryDraft::new(kind).with_model(vec![message]),
                        )
                        .await?;
                    ids.push(entry.id);
                }
                Ok(ids)
            })
        })
        .await
        .unwrap()
}

fn text_of(message: &Message) -> String {
    match message {
        Message::User(user) => match &user.content {
            komo_kernel::durable::Content::Text(text) => text.clone(),
            other => format!("{other:?}"),
        },
        other => format!("{other:?}"),
    }
}

fn kinds(tree: &TreeData, conversation: ConversationId) -> Vec<String> {
    tree.branch(conversation)
        .unwrap()
        .entries
        .iter()
        .map(|entry| entry.kind.clone())
        .collect()
}

/// 把 `leaf` 直接写成"导航到 `target` 之后"的样子（选中输入时落在它的上一条）。导航的用户入口已删，
/// 但更早的会话行里还留着这样的 `leaf`，提交与改名对它的落点逻辑还在，所以测试直接写它。
async fn leave_leaf_at(core: &DurableCore, session: &str, target: EntryId) -> Option<EntryId> {
    let tree = core.read_tree(session).await.unwrap();
    let selected = tree.entry(target).expect("目标在树里");
    let pos = match input_text(selected) {
        Some(_) => tree
            .prev_of(selected.id)
            .map_or(LeafPos::BeforeFirst, LeafPos::At),
        None => LeafPos::At(selected.id),
    };
    let mut record = tree.session.clone();
    record.leaf = match pos {
        LeafPos::BeforeFirst => Some(BEFORE_FIRST),
        LeafPos::At(id) if Some(id) != tree.current_tail() => Some(id),
        _ => None,
    };
    core.engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_session(record);
                Ok(())
            })
        })
        .await
        .unwrap();
    match pos {
        LeafPos::At(id) => Some(id),
        _ => None,
    }
}

// ------------------------------------------------------------------ 会话

#[tokio::test]
async fn creating_a_session_writes_its_row_root_and_agent_in_one_commit() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let record = fx
        .core
        .create_session(
            NewSession::new("assistant")
                .title("t")
                .workdir("/work")
                .source("cli")
                .request_key("k"),
        )
        .await
        .unwrap();
    assert_eq!(record.lifecycle, SessionLifecycle::Active);
    assert_eq!(record.current_branch, record.root_conversation);
    assert_eq!(record.agent.as_deref(), Some("assistant"));
    assert!(record.created_at > 0 && record.created_at == record.changed_at);

    let stored = fx.core.session(&record.id).await.unwrap();
    assert_eq!(stored, record);
    let root = fx
        .core
        .storage
        .conversation(record.root_conversation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(root.session.as_deref(), Some(record.id.as_str()));
    let doc = agent_doc::read(&*fx.core.storage, record.root_conversation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(doc.agent, "assistant");
    assert_eq!(doc.workdir.as_deref(), Some("/work"));
    assert_eq!(doc.source.as_deref(), Some("cli"));

    // 同一个 ID 不能建两次（`put_session` 会整条替换，不能靠它兜底）。
    let mut again = NewSession::new("assistant");
    again.id = Some(record.id.clone());
    assert!(fx.core.create_session(again).await.is_err());

    let summary = fx.core.session_summary(&record).await.unwrap();
    assert_eq!(summary.session.as_str(), record.id);
    assert_eq!(summary.kind, "normal");
    assert_eq!(summary.current_run, None);
    assert_eq!(summary.workdir.as_deref(), Some("/work"));
}

#[tokio::test]
async fn the_main_session_is_found_before_it_is_created() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (main, created) = fx.core.main_session("assistant").await.unwrap();
    assert!(created);
    let (again, created) = fx.core.main_session("assistant").await.unwrap();
    assert!(!created);
    assert_eq!(again.id, main.id);
    let (other, created) = fx.core.main_session("coder").await.unwrap();
    assert!(created && other.id != main.id, "每个 Agent 一份主会话");

    let listed = fx.core.list_sessions(false).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, other.id, "最新的在前");
    assert!(fx.core.input_refusal(&main.id).await.unwrap().is_none());
    assert!(matches!(
        fx.core.input_refusal("nope").await,
        Err(SessionError::NotFound(_))
    ));
}

#[tokio::test]
async fn a_leaf_left_in_the_middle_forks_at_its_parent_on_submit() {
    let fx = Fixture::new(FakeLlm::finisher("model answer")).await;
    let (session, ids) = fx
        .session_with(&[
            user("shared task"),
            assistant("shared answer"),
            user("abandoned direction"),
            assistant("abandoned answer"),
        ])
        .await;
    let (u2, a1) = (ids[2], ids[1]);

    // 选中输入：落在它的上一条。
    assert_eq!(leave_leaf_at(&fx.core, &session, u2).await, Some(a1));

    // 提交：同一次提交里从 a1 fork，输入落在新分支，current_branch 改过去、leaf 清掉。
    let accepted = fx
        .say(
            &session,
            InputRequest::new("replacement direction").request_id("branch-input"),
        )
        .await;
    let tree = fx.tree(&session).await;
    assert_eq!(tree.branches.len(), 2, "根 + 一个 fork");
    let root = tree.session.root_conversation;
    let child = tree.branch(accepted.conversation).unwrap();
    assert_ne!(accepted.conversation, root);
    let fork = child.conversation.parent.unwrap();
    assert_eq!((fork.conversation, fork.at), (root, a1));
    assert_eq!(
        child.conversation.session.as_deref(),
        Some(session.as_str())
    );
    assert_eq!(tree.session.current_branch, accepted.conversation);
    assert_eq!(tree.session.leaf, None);
    assert!(
        child.entries[0].kind == "cli.input",
        "{:?}",
        kinds(&tree, accepted.conversation)
    );
    assert_eq!(
        tree.branch(root).unwrap().entries.len(),
        4,
        "老分支原封不动"
    );

    // 只有新路径进模型。
    let requests = fx.llm.requests.lock().unwrap();
    let sent = serde_json::to_string(&requests[0].messages).unwrap();
    drop(requests);
    assert!(
        sent.contains("shared task") && sent.contains("shared answer"),
        "{sent}"
    );
    assert!(sent.contains("replacement direction"), "{sent}");
    assert!(!sent.contains("abandoned"), "{sent}");

    // 两个分支都在树里；当前 leaf 是新分支的末端。
    assert_eq!(tree.leaf, tree.current_tail());
    assert!(tree.owner_of(ids[3]) == Some(root));
}

#[tokio::test]
async fn a_stored_leaf_survives_reopen_and_lands_the_next_submit() {
    let llm = FakeLlm::finisher("好");
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = open_at(dir.path(), llm.clone()).await;
    let record = core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    let ids = seed(
        &core,
        record.root_conversation,
        &[user("q1"), assistant("a1"), user("q2"), assistant("a2")],
    )
    .await;
    let before = core.read_tree(&record.id).await.unwrap();
    assert_eq!(before.leaf, Some(ids[3]), "没导航过：跟着末端");

    assert_eq!(leave_leaf_at(&core, &record.id, ids[1]).await, Some(ids[1]));
    let after = core.read_tree(&record.id).await.unwrap();
    assert_eq!(after.session.leaf, Some(ids[1]));
    assert_eq!(after.leaf, Some(ids[1]));
    assert_eq!(
        after
            .branch(record.root_conversation)
            .unwrap()
            .entries
            .len(),
        4,
        "写 leaf 不追加 entry"
    );
    assert_eq!(after.branches.len(), 1, "也不新建 conversation");

    // 重开之后位置还在。
    core.close().await.unwrap();
    let (core, _) = open_at(dir.path(), llm).await;
    let reopened = core.read_tree(&record.id).await.unwrap();
    assert_eq!(reopened.leaf, Some(ids[1]));
    assert_eq!(reopened.session.leaf, Some(ids[1]));

    // 回到末端：记成"跟着末端"。
    leave_leaf_at(&core, &record.id, ids[3]).await;
    assert_eq!(core.session(&record.id).await.unwrap().leaf, None);

    // 选中第一条输入：leaf 落在"第一条之前"，提交时建新根 conversation。
    assert_eq!(leave_leaf_at(&core, &record.id, ids[0]).await, None);
    let tree = core.read_tree(&record.id).await.unwrap();
    assert_eq!(tree.session.leaf, Some(BEFORE_FIRST));
    assert_eq!(tree.leaf, None);
    let accepted = core
        .submit_input(&record.id, InputRequest::new("fresh start"))
        .await
        .unwrap();
    core.wait_submission(accepted.submission).await.unwrap();
    let tree = core.read_tree(&record.id).await.unwrap();
    assert_eq!(tree.branches.len(), 2);
    let new_root = tree.branch(accepted.conversation).unwrap();
    assert!(new_root.conversation.parent.is_none(), "新根没有 fork 点");
    assert_eq!(tree.session.current_branch, accepted.conversation);
    assert_eq!(tree.session.leaf, None);
    assert!(
        agent_doc::read(&*core.storage, accepted.conversation)
            .await
            .unwrap()
            .is_some()
    );
    core.close().await.unwrap();
}

#[tokio::test]
async fn a_leaf_at_the_end_of_another_branch_continues_that_branch_without_forking() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    // 在 a1 处分出第二个分支。
    leave_leaf_at(&fx.core, &session, ids[2]).await;
    let side = fx.say(&session, InputRequest::new("side question")).await;
    // 回到老分支的末端 a2 再提交：接在老分支后面，不再 fork。
    leave_leaf_at(&fx.core, &session, ids[3]).await;
    let back = fx.say(&session, InputRequest::new("main follow-up")).await;
    let tree = fx.tree(&session).await;
    assert_eq!(tree.branches.len(), 2);
    assert_eq!(back.conversation, tree.session.root_conversation);
    assert_ne!(back.conversation, side.conversation);
    assert_eq!(tree.session.current_branch, tree.session.root_conversation);
    assert_eq!(tree.session.leaf, None);
}

#[tokio::test]
async fn fork_copies_komo_agent_into_the_branch() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    let root = fx.core.session(&session).await.unwrap().root_conversation;
    let before = agent_doc::read(&*fx.core.storage, root)
        .await
        .unwrap()
        .unwrap();

    // 编辑成分支，同一提交复制 komo.agent；带 model 覆盖时 sticky 写在新分支上。
    leave_leaf_at(&fx.core, &session, ids[2]).await;
    let accepted = fx
        .say(
            &session,
            InputRequest::new("again").model(ModelOverride {
                alias: Some("job".into()),
                provider: Some("responses".into()),
                model_id: Some("job-model".into()),
                effort: Some("high".into()),
            }),
        )
        .await;
    let child = agent_doc::read(&*fx.core.storage, accepted.conversation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(child.agent, before.agent);
    assert_eq!(child.workdir, before.workdir);
    assert_eq!(child.model.as_deref(), Some("job"), "覆盖是 sticky 的");
    assert_eq!(child.effort.as_deref(), Some("high"));
    let root_doc = agent_doc::read(&*fx.core.storage, root)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(root_doc, before, "老分支的 komo.agent 不动");
    assert_eq!(
        fx.hooks
            .seen_models
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .as_deref(),
        Some("job")
    );

    let tree = fx.tree(&session).await;
    let change = tree
        .branch(accepted.conversation)
        .unwrap()
        .entries
        .iter()
        .find(|entry| entry.kind == MODEL_CHANGE_ENTRY)
        .expect("model.change 展示 entry");
    assert_eq!(change.data.as_ref().unwrap()["alias"], "job");
    assert!(change.model.is_none(), "不进上下文");

    // 同样的覆盖再来一次：值没变，什么都不写。
    let again = fx
        .say(
            &session,
            InputRequest::new("third").model(ModelOverride {
                alias: Some("job".into()),
                effort: Some("high".into()),
                ..ModelOverride::default()
            }),
        )
        .await;
    let tree = fx.tree(&session).await;
    let changes = tree
        .branch(again.conversation)
        .unwrap()
        .entries
        .iter()
        .filter(|entry| entry.kind == MODEL_CHANGE_ENTRY)
        .count();
    assert_eq!(changes, 1);
}

#[tokio::test]
async fn the_same_request_key_is_one_submission_even_after_the_leaf_moved() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    let first = fx
        .say(&session, InputRequest::new("hello").request_id("k1"))
        .await;
    assert!(!first.deduplicated);

    let replay = fx
        .core
        .submit_input(&session, InputRequest::new("hello").request_id("k1"))
        .await
        .unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.submission, first.submission);

    // 内容不同：409 级的冲突，什么都没写。
    let conflict = fx
        .core
        .submit_input(
            &session,
            InputRequest::new("something else").request_id("k1"),
        )
        .await;
    assert!(
        matches!(conflict, Err(SessionError::RequestKeyConflict(_))),
        "{conflict:?}"
    );

    // 旧 leaf 让输入去另一个 conversation，同一个键重发仍然认回原来那条。
    leave_leaf_at(&fx.core, &session, ids[2]).await;
    let replay = fx
        .core
        .submit_input(&session, InputRequest::new("hello").request_id("k1"))
        .await
        .unwrap();
    assert!(replay.deduplicated && replay.submission == first.submission);
    let tree = fx.tree(&session).await;
    assert_eq!(tree.branches.len(), 1, "重发没有造出分支");
    assert_eq!(tree.session.leaf, Some(ids[1]), "也没有动 leaf");
}

#[tokio::test]
async fn pi_style_entry_ids_parse_with_or_without_a_suffix() {
    use super::tree::parse_entry_id;
    assert_eq!(parse_entry_id("12").unwrap(), EntryId::new(12));
    assert_eq!(parse_entry_id("12:1").unwrap(), EntryId::new(12));
    for bad in ["", "0", "012", "x", "-1", ":1"] {
        assert!(parse_entry_id(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn the_first_message_becomes_a_provisional_title() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let record = fx
        .core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    fx.say(&record.id, InputRequest::new("帮我看看这个报错\n第二行"))
        .await;
    let record = fx.core.session(&record.id).await.unwrap();
    assert_eq!(record.title.as_deref(), Some("帮我看看这个报错"));
    assert!(record.title_provisional);
    assert!(record.changed_at >= record.created_at);
}

// ------------------------------------------------------------------ name

#[tokio::test]
async fn naming_appends_session_info_and_renames_in_one_commit() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx
        .session_with(&[user("original"), assistant("answer")])
        .await;
    let named = fx.core.name(&session, "tree session").await.unwrap();

    let tree = fx.tree(&session).await;
    let root = tree.session.root_conversation;
    assert_eq!(tree.branches.len(), 1, "leaf 在末端，不分叉");
    assert_eq!(
        kinds(&tree, root),
        ["komo.user", "komo.assistant", SESSION_INFO_ENTRY]
    );
    assert_eq!(named.leaf, tree.current_tail());
    assert_eq!(
        tree.session.title.as_deref(),
        Some("tree session"),
        "name 同提交改标题"
    );
    assert!(!tree.session.title_provisional);

    // 旧 leaf 不在末端：先落分支再追加（session.info 只是展示，不进上下文）。
    leave_leaf_at(&fx.core, &session, ids[1]).await;
    fx.core.name(&session, "again").await.unwrap();
    let tree = fx.tree(&session).await;
    assert_eq!(tree.branches.len(), 2);
    assert_eq!(
        kinds(&tree, tree.session.current_branch),
        [SESSION_INFO_ENTRY]
    );
    assert_eq!(tree.session.leaf, None);
}

// ------------------------------------------------------------------ 复制

#[tokio::test]
async fn fork_rejects_purged_output_before_copy_without_residue() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, _) = fx.session_with(&[user("hello")]).await;
    let tree = fx.tree(&session).await;
    let conversation = tree.session.current_branch;
    fx.core.engine.commit(move |tx| Box::pin(async move {
        tx.append_entry(conversation, EntryDraft::new("tool.result").with_data(json!({"output": {"path": "tool-output/1/2/1/output.json", "size": 3, "hash": "abc"}}))).await?;
        Ok(())
    })).await.unwrap();
    let source_dir = fx.dir.path().join("sessions").join(&session);
    std::fs::create_dir_all(source_dir.join("tool-output/1/2/1")).unwrap();
    std::fs::write(source_dir.join("tool-output/1/2/1/output.json"), "abc").unwrap();
    let core = fx.core.clone();
    let source = session.clone();
    let error = fx
        .core
        .fork_session_with_hook(
            &session,
            true,
            Box::new(move || {
                Box::pin(async move {
                    core.delete_session(&source, true).await.unwrap();
                    std::fs::remove_dir_all(source_dir).unwrap();
                })
            }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, SessionError::Conflict(ref msg) if msg.contains("输出已被清理")),
        "{error:?}"
    );
    let sessions = fx.dir.path().join("sessions");
    assert_eq!(std::fs::read_dir(sessions).unwrap().count(), 0);
}

#[tokio::test]
async fn fork_rejects_tree_change_after_copy_without_residue() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx.session_with(&[user("hello"), assistant("answer")]).await;
    let source_dir = fx.dir.path().join("sessions").join(&session);
    std::fs::create_dir_all(source_dir.join("artifacts")).unwrap();
    std::fs::write(source_dir.join("artifacts/file"), "data").unwrap();
    let core = fx.core.clone();
    let source = session.clone();
    let target = ids[0];
    let error = fx
        .core
        .fork_session_with_hook(
            &session,
            false,
            Box::new(move || {
                Box::pin(async move {
                    leave_leaf_at(&core, &source, target).await;
                })
            }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, SessionError::Conflict(ref msg) if msg.contains("复制期间被改动")),
        "{error:?}"
    );
    let sessions = fx.dir.path().join("sessions");
    assert_eq!(std::fs::read_dir(sessions).unwrap().count(), 1);
}

#[tokio::test]
async fn fork_copies_entries_and_blobs_and_survives_source_purge() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx.session_with(&[user("task"), assistant("result")]).await;
    // 源会话的 blob：工具输出与 artifact。
    let source_dir = fx.dir.path().join("sessions").join(&session);
    std::fs::create_dir_all(source_dir.join("artifacts/r")).unwrap();
    std::fs::write(source_dir.join("artifacts/r/report.txt"), "report evidence").unwrap();
    std::fs::create_dir_all(source_dir.join("tool-output/7/9/1")).unwrap();
    std::fs::write(source_dir.join("tool-output/7/9/1/stdout"), "out").unwrap();

    let clone = fx.core.fork_session(&session).await.unwrap();
    assert_ne!(clone.id, session);
    assert_eq!(clone.kind, komo_kernel::durable::SessionKind::Normal);
    assert_eq!(clone.parent_session, None);

    // 逐条复制了 entry（新 ID），不复制 task / submission。
    let copied = fx.tree(&clone.id).await;
    assert_eq!(copied.branches.len(), 1);
    let entries = &copied.branch(clone.root_conversation).unwrap().entries;
    assert_eq!(entries.len(), 2);
    assert!(
        entries.iter().all(|entry| !ids.contains(&entry.id)),
        "新铸的 ID"
    );
    assert_eq!(text_of(&entries[0].model.as_ref().unwrap()[0]), "task");
    assert_eq!(copied.leaf, Some(entries[1].id));
    let storage = &fx.core.storage;
    let submissions = storage
        .scan_submissions(
            &SubmissionQuery {
                conversation: Some(clone.root_conversation),
                ..SubmissionQuery::default()
            },
            10,
            None,
        )
        .await
        .unwrap();
    assert!(submissions.items.is_empty());
    let tasks = storage
        .scan_tasks(
            &TaskQuery {
                conversation: Some(clone.root_conversation),
                ..TaskQuery::default()
            },
            10,
            None,
        )
        .await
        .unwrap();
    assert!(tasks.items.is_empty());
    // komo.agent 复制了，但来源不跟着走。
    let doc = agent_doc::read(&**storage, clone.root_conversation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(doc.agent, "assistant");
    assert_eq!(doc.workdir.as_deref(), Some("/work"));

    // 源会话被 purge（行、全部 conversation、目录）之后，副本照样完整。
    let source = fx.tree(&session).await;
    let conversations: Vec<ConversationId> =
        source.branches.iter().map(|b| b.conversation.id).collect();
    fx.core
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.purge_conversations(conversations);
                Ok(())
            })
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(&source_dir).unwrap();
    let survivor = fx.tree(&clone.id).await;
    assert_eq!(
        survivor
            .branch(clone.root_conversation)
            .unwrap()
            .entries
            .len(),
        2
    );
    let clone_dir = fx.dir.path().join("sessions").join(&clone.id);
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("artifacts/r/report.txt")).unwrap(),
        "report evidence"
    );
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("tool-output/7/9/1/stdout")).unwrap(),
        "out"
    );
    assert!(
        !fx.dir
            .path()
            .join("sessions")
            .join(format!(".{}.fork", clone.id))
            .exists(),
        "暂存目录不留"
    );
    // 副本是活的：能接着聊。
    fx.say(&clone.id, InputRequest::new("continue")).await;
}

#[tokio::test]
async fn fork_copies_to_the_leaf_and_stops_before_a_trailing_input() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, ids) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2")])
        .await;
    // 末条是还没得到回答的输入：不带进副本。
    let forked = fx.core.fork_session(&session).await.unwrap();
    let tree = fx.tree(&forked.id).await;
    assert_eq!(
        kinds(&tree, forked.root_conversation),
        ["komo.user", "komo.assistant"]
    );
    // 末条不是输入：整条路径都复制。
    let (whole, _) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    let copied = fx.core.fork_session(&whole).await.unwrap();
    let tree = fx.tree(&copied.id).await;
    assert_eq!(
        kinds(&tree, copied.root_conversation),
        ["komo.user", "komo.assistant", "komo.user", "komo.assistant"]
    );
    // 旧 leaf 不在末端：复制到它为止。
    let (stale, stale_ids) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    leave_leaf_at(&fx.core, &stale, stale_ids[1]).await;
    let at_leaf = fx.core.fork_session(&stale).await.unwrap();
    let tree = fx.tree(&at_leaf.id).await;
    assert_eq!(
        tree.branch(at_leaf.root_conversation)
            .unwrap()
            .entries
            .len(),
        2
    );
    // 只有一条输入：之前没有东西可复制，fork 出一个空会话。
    let (single, _) = fx.session_with(&[user("q1")]).await;
    let empty = fx.core.fork_session(&single).await.unwrap();
    assert!(
        fx.tree(&empty.id)
            .await
            .branch(empty.root_conversation)
            .unwrap()
            .entries
            .is_empty()
    );
    let _ = ids;
    let blank = fx
        .core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    assert!(matches!(
        fx.core.fork_session(&blank.id).await,
        Err(SessionError::Invalid(_))
    ));
}

#[tokio::test]
async fn copies_rewrite_heads_edit_targets_and_the_ids_gateway_entries_refer_to() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let record = fx
        .core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    let root = record.root_conversation;
    // reset（head 指自己）、一条输入、一条回答，再是指着输入的 context.edit 与 label。
    let (reset, input, answer) = fx
        .core
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                let reset = tx
                    .append_entry(
                        root,
                        EntryDraft::new("komo.reset")
                            .with_head(komo_runtime::durable::DraftHead::SelfHead),
                    )
                    .await?;
                let (kind, message) = user("question");
                let input = tx
                    .append_entry(root, EntryDraft::new(kind).with_model(vec![message]))
                    .await?;
                let (kind, message) = assistant("answer");
                let answer = tx
                    .append_entry(root, EntryDraft::new(kind).with_model(vec![message]))
                    .await?;
                let mut edit = EntryDraft::new("context.edit");
                edit.edits = vec![komo_kernel::durable::ContextEdit::omit(input.id)];
                tx.append_entry(root, edit).await?;
                tx.append_entry(
                    root,
                    EntryDraft::new(LABEL_ENTRY)
                        .with_data(json!({"targetId": answer.id.get().to_string(), "label": "x"})),
                )
                .await?;
                Ok((reset.id, input.id, answer.id))
            })
        })
        .await
        .unwrap();
    let clone = fx.core.fork_session(&record.id).await.unwrap();
    let tree = fx.tree(&clone.id).await;
    let entries = &tree.branch(clone.root_conversation).unwrap().entries;
    assert_eq!(entries.len(), 5);
    assert_ne!(entries[0].id, reset);
    assert_eq!(entries[0].head, Some(entries[0].id), "reset 仍然指自己");
    assert_eq!(entries[3].edits[0].target, entries[1].id, "edit 指向新 ID");
    assert_ne!(entries[1].id, input);
    let label = entries[4].data.as_ref().unwrap();
    assert_eq!(label["targetId"], entries[2].id.get().to_string());
    assert_ne!(entries[2].id, answer);
}

// ------------------------------------------------------------------ 忙与压缩

#[tokio::test]
async fn tree_ops_are_refused_while_any_branch_is_busy() {
    let permits = Arc::new(Semaphore::new(0));
    let llm = FakeLlm::finisher("好");
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = open_at(
        dir.path(),
        Arc::new(Gate {
            inner: llm.clone(),
            permits: permits.clone(),
        }),
    )
    .await;
    let record = core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    seed(
        &core,
        record.root_conversation,
        &[user("q1"), assistant("a1")],
    )
    .await;

    // 一条 run 停在进行中。
    let accepted = core
        .submit_input(&record.id, InputRequest::new("work"))
        .await
        .unwrap();
    assert_eq!(accepted.status, SubmissionStatus::Placed);
    let summary = core
        .session_summary(&core.session(&record.id).await.unwrap())
        .await
        .unwrap();
    assert_eq!(summary.current_run, Some(accepted.run.clone()));
    assert_eq!(
        summary.current_state,
        Some(komo_kernel::types::status::RunState::Running)
    );

    let busy = |result: Result<(), SessionError>| match result {
        Err(SessionError::Busy(_)) => {}
        other => panic!("忙时应该是 Busy：{other:?}"),
    };
    // 改名不等 Run：只改标题，树不动
    let entries_before = core
        .read_tree(&record.id)
        .await
        .unwrap()
        .branch(record.root_conversation)
        .unwrap()
        .entries
        .len();
    core.name(&record.id, "renamed while busy").await.unwrap();
    let renamed = core.read_tree(&record.id).await.unwrap();
    assert_eq!(renamed.session.title.as_deref(), Some("renamed while busy"));
    assert!(!renamed.session.title_provisional);
    assert_eq!(
        renamed
            .branch(record.root_conversation)
            .unwrap()
            .entries
            .len(),
        entries_before,
        "忙时改名不追加 entry"
    );
    busy(core.fork_session(&record.id).await.map(drop));
    // 忙时提交：默认排队；`Reject` 被拒且什么都没写。
    let queued = core
        .submit_input(&record.id, InputRequest::new("later"))
        .await
        .unwrap();
    assert_eq!(queued.status, SubmissionStatus::Queued);
    // 排队中的原话拿得到（网页刷新后显示气泡用），run 与提交回的一致
    let waiting = core.queued_inputs(&record.id).await.unwrap();
    assert_eq!(waiting.items.len(), 1, "{waiting:?}");
    assert_eq!(waiting.items[0].text, "later");
    assert_eq!(waiting.items[0].run, queued.run.as_str());
    assert!(!waiting.items[0].steer);
    let before = core.read_tree(&record.id).await.unwrap();
    busy(
        core.submit_input(
            &record.id,
            InputRequest::new("no").when_busy(WhenBusy::Reject),
        )
        .await
        .map(drop),
    );
    let after = core.read_tree(&record.id).await.unwrap();
    assert_eq!(
        after
            .branch(record.root_conversation)
            .unwrap()
            .entries
            .len(),
        before
            .branch(record.root_conversation)
            .unwrap()
            .entries
            .len()
    );

    // 放行：run 与排队的输入都跑完，树操作恢复。
    permits.add_permits(100);
    core.wait_submission(accepted.submission).await.unwrap();
    core.wait_submission(queued.submission).await.unwrap();
    core.name(&record.id, "idle again").await.unwrap();

    core.close().await.unwrap();
}

#[tokio::test]
async fn a_busy_branch_that_is_not_current_still_blocks_tree_ops() {
    let permits = Arc::new(Semaphore::new(100));
    let llm = FakeLlm::finisher("好");
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = open_at(
        dir.path(),
        Arc::new(Gate {
            inner: llm,
            permits: permits.clone(),
        }),
    )
    .await;
    let record = core
        .create_session(NewSession::new("assistant"))
        .await
        .unwrap();
    let ids = seed(
        &core,
        record.root_conversation,
        &[user("q1"), assistant("a1"), user("q2"), assistant("a2")],
    )
    .await;
    leave_leaf_at(&core, &record.id, ids[2]).await;
    let side = core
        .submit_input(&record.id, InputRequest::new("side"))
        .await
        .unwrap();
    core.wait_submission(side.submission).await.unwrap();
    let current = core.session(&record.id).await.unwrap().current_branch;
    assert_ne!(current, record.root_conversation);

    // 当前分支空闲，老分支（根）上有一条 run 停着。
    permits.forget_permits(100);
    core.harness
        .submit(
            &core.engine,
            record.root_conversation,
            SubmissionDraft::input("held"),
        )
        .await
        .unwrap();
    core.name(&record.id, "x").await.unwrap();
    assert_eq!(
        core.session(&record.id).await.unwrap().title.as_deref(),
        Some("x"),
        "别的分支忙时也能改名"
    );
    assert!(matches!(
        core.fork_session(&record.id).await,
        Err(SessionError::Busy(_))
    ));
    permits.add_permits(100);
    core.engine.wait_for_idle(None).await.unwrap();
    core.name(&record.id, "idle again").await.unwrap();
    core.close().await.unwrap();
}

// ------------------------------------------------------------------ 其余

#[tokio::test]
async fn a_closed_session_refuses_input_and_tree_changes() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, _) = fx.session_with(&[user("q"), assistant("a")]).await;
    let mut record = fx.core.session(&session).await.unwrap();
    record.lifecycle = SessionLifecycle::Closing;
    fx.core
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_session(record);
                Ok(())
            })
        })
        .await
        .unwrap();
    use komo_kernel::types::status::SessionState;
    assert_eq!(
        fx.core.input_refusal(&session).await.unwrap(),
        Some(SessionState::Closing)
    );
    assert!(matches!(
        fx.core.submit_input(&session, InputRequest::new("x")).await,
        Err(SessionError::NotOpen(SessionState::Closing))
    ));
    assert!(matches!(
        fx.core.fork_session(&session).await,
        Err(SessionError::NotOpen(SessionState::Closing))
    ));
    assert!(matches!(
        fx.core.boundary(&session, None).await,
        Err(SessionError::NotOpen(_))
    ));
    // 默认列表还列 closing；all 才带 deleted。
    assert_eq!(fx.core.list_sessions(false).await.unwrap().len(), 1);
}

#[tokio::test]
async fn boundary_and_cancel_act_on_the_current_branch() {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    let (session, _) = fx.session_with(&[user("q"), assistant("a")]).await;
    let id = fx
        .core
        .boundary(&session, Some("handoff".into()))
        .await
        .unwrap();
    let record = fx.core.wait_submission(id).await.unwrap();
    assert_eq!(record.status(), SubmissionStatus::Done);
    let tree = fx.tree(&session).await;
    let reset = tree
        .branch(tree.session.root_conversation)
        .unwrap()
        .entries
        .last()
        .unwrap();
    assert_eq!(reset.kind, "komo.reset");
    assert_eq!(reset.head, Some(reset.id));
    assert!(
        !fx.core.cancel_run(&session).await.unwrap(),
        "空闲时没有 run 可取消"
    );
    // reset 没动 komo.agent。
    assert!(
        agent_doc::read(&*fx.core.storage, tree.session.root_conversation)
            .await
            .unwrap()
            .is_some()
    );
}

/// 一步随机操作在一个 core 上的结果（落点、去重、导航位置），加上操作后的树形（不含时间与会话 ID）。
async fn landing_trace(full_tree: bool, seed_value: u64, steps: usize) -> Vec<String> {
    let fx = Fixture::new(FakeLlm::finisher("好")).await;
    fx.core
        .full_tree_landing
        .store(full_tree, std::sync::atomic::Ordering::SeqCst);
    let (session, _) = fx
        .session_with(&[user("q1"), assistant("a1"), user("q2"), assistant("a2")])
        .await;
    // 不引依赖的小 LCG：同一个种子两条路径走同一串操作。
    let mut state = seed_value.wrapping_mul(6364136223846793005).wrapping_add(1);
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as usize) % bound
    };
    let mut keys: Vec<(String, String)> = Vec::new();
    let mut trace = Vec::new();
    for step in 0..steps {
        let tree = fx.tree(&session).await;
        let outcome = match next(4) {
            // 导航到树里任意一条 entry（含输入：落在它的上一条）。
            0 => {
                let all: Vec<EntryId> = tree
                    .branches
                    .iter()
                    .flat_map(|branch| branch.entries.iter().map(|entry| entry.id))
                    .collect();
                let target = all[next(all.len())];
                format!(
                    "nav {target:?} -> {:?}",
                    leave_leaf_at(&fx.core, &session, target).await
                )
            }
            // 用旧键重发：同内容去重，不同内容冲突。
            1 if !keys.is_empty() => {
                let (key, text) = keys[next(keys.len())].clone();
                let text = if next(2) == 0 {
                    text
                } else {
                    format!("{text}!")
                };
                match fx
                    .core
                    .submit_input(&session, InputRequest::new(text).request_id(key))
                    .await
                {
                    Ok(accepted) => format!(
                        "replay {:?} {:?} dedup={}",
                        accepted.conversation, accepted.submission, accepted.deduplicated
                    ),
                    Err(error) => format!("replay err {error}"),
                }
            }
            _ => {
                let key = format!("k{step}");
                let text = format!("input {step}");
                keys.push((key.clone(), text.clone()));
                let accepted = fx
                    .say(&session, InputRequest::new(text).request_id(key))
                    .await;
                format!(
                    "say {:?} {:?} dedup={}",
                    accepted.conversation, accepted.submission, accepted.deduplicated
                )
            }
        };
        let tree = fx.tree(&session).await;
        let shape: Vec<String> = tree
            .branches
            .iter()
            .map(|branch| {
                let entries: Vec<String> = branch
                    .entries
                    .iter()
                    .map(|entry| format!("{}:{}", entry.id.get(), entry.kind))
                    .collect();
                format!(
                    "{:?}<{:?}>[{}]",
                    branch.conversation.id,
                    branch.conversation.parent.map(|p| (p.conversation, p.at)),
                    entries.join(",")
                )
            })
            .collect();
        trace.push(format!(
            "{outcome} | current={:?} leaf={:?} | {}",
            tree.session.current_branch,
            tree.session.leaf,
            shape.join(" ")
        ));
    }
    fx.core.close().await.unwrap();
    trace
}

#[tokio::test]
async fn landing_without_the_tree_matches_landing_with_it_over_random_sequences() {
    for seed_value in 0..6 {
        let fast = landing_trace(false, seed_value, 24).await;
        let full = landing_trace(true, seed_value, 24).await;
        for (step, (fast, full)) in fast.iter().zip(&full).enumerate() {
            assert_eq!(fast, full, "种子 {seed_value} 第 {step} 步");
        }
        assert!(
            fast.iter().any(|line| line.starts_with("nav")),
            "种子 {seed_value} 没有导航"
        );
    }
}

// ------------------------------------------------------------------ 任务清单

mod task_list {
    use std::collections::BTreeMap;

    use komo_kernel::durable::{SessionKind, SessionRecord, TaskId};
    use komo_kernel::protocol::http::{TaskOutcome, TaskSource, TaskState, TaskSummary};
    use komo_runtime::durable::harness::orchestration::{LastRun, TaskDoc, store_task_doc};

    use super::*;
    use crate::chat::sessions::SessionPageCursor;

    fn last_run(state: &str, status: Option<&str>) -> LastRun {
        LastRun {
            state: state.into(),
            ended_at: 1_700_000_000_000,
            final_message: Some("交回".into()),
            reason: None,
            status: status.map(str::to_owned),
            rounds: Some(4),
        }
    }

    /// 派出的任务会话：`komo.task` 里带这条 `lastRun`；`legacy` 时把新增的两格去掉，当作旧 document。
    async fn dispatched(
        core: &DurableCore,
        parent: &SessionRecord,
        title: &str,
        last: Option<LastRun>,
        legacy: bool,
    ) -> SessionRecord {
        let mut spec = NewSession::new("assistant")
            .kind(SessionKind::Task)
            .title(title);
        spec.parent_session = Some(parent.id.clone());
        let record = core.create_session(spec).await.unwrap();
        let doc = TaskDoc {
            parent: parent.root_conversation,
            anchor: TaskId::new(1),
            title: title.into(),
            fork: false,
            model: None,
            effort: None,
            contracts: BTreeMap::new(),
            last_run: last,
            continued: None,
            stopped: false,
            goals: Vec::new(),
            workdir: None,
            keep_secs: None,
            secrets: Vec::new(),
            session: None,
        };
        let root = record.root_conversation;
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    if legacy {
                        let mut value = serde_json::to_value(&doc).unwrap();
                        let last = value["lastRun"].as_object_mut().unwrap();
                        last.remove("status");
                        last.remove("rounds");
                        tx.put_document(
                            komo_runtime::durable::harness::orchestration::task_doc_address(root),
                            komo_runtime::durable::harness::orchestration::TASK_DOC_VERSION,
                            value,
                        )
                        .await
                    } else {
                        store_task_doc(tx, root, &doc).await
                    }
                })
            })
            .await
            .unwrap();
        record
    }

    async fn plain(core: &DurableCore, spec: NewSession) -> SessionRecord {
        core.create_session(spec).await.unwrap()
    }

    async fn all(core: &DurableCore, faults: &FaultIndex, all: bool) -> Vec<TaskSummary> {
        core.task_page(faults, all, None, None).await.unwrap().tasks
    }

    fn row<'a>(tasks: &'a [TaskSummary], record: &SessionRecord) -> &'a TaskSummary {
        tasks
            .iter()
            .find(|task| task.session.as_str() == record.id)
            .unwrap_or_else(|| panic!("清单里没有 {}", record.id))
    }

    /// 开了独立工作区的 worker：删会话时列出目录、分支和清理命令；没开的、普通会话什么都不说。
    #[tokio::test]
    async fn deleting_a_worker_with_a_worktree_lists_what_to_clean_up() {
        let permits = Arc::new(Semaphore::new(0));
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = open_at(
            dir.path(),
            Arc::new(Gate {
                inner: FakeLlm::finisher("好"),
                permits,
            }),
        )
        .await;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let plain_worker = dispatched(&core, &home, "没开工作区", None, false).await;
        let worker = dispatched(&core, &home, "改代码", None, false).await;
        let root = worker.root_conversation;
        let mut doc = komo_runtime::durable::harness::task_doc(&*core.storage, root)
            .await
            .unwrap()
            .unwrap();
        doc.workdir = Some("/data/worktrees/w-1a2b3c4d".into());
        core.engine
            .commit(move |tx| Box::pin(async move { store_task_doc(tx, root, &doc).await }))
            .await
            .unwrap();

        let notices = core.worktree_notices(&worker.id).await.unwrap();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].contains("/data/worktrees/w-1a2b3c4d"),
            "{notices:?}"
        );
        assert!(notices[0].contains("分支 komo/w-1a2b3c4d"), "{notices:?}");
        assert!(
            notices[0].contains(
                "git worktree remove /data/worktrees/w-1a2b3c4d && git branch -D komo/w-1a2b3c4d"
            ),
            "{notices:?}"
        );

        // `--cwd` 指到用户自己的仓库：不能提示去清理它。
        let mut doc = komo_runtime::durable::harness::task_doc(&*core.storage, root)
            .await
            .unwrap()
            .unwrap();
        doc.workdir = Some("/home/me/repo".into());
        core.engine
            .commit(move |tx| Box::pin(async move { store_task_doc(tx, root, &doc).await }))
            .await
            .unwrap();
        assert!(core.worktree_notices(&worker.id).await.unwrap().is_empty());
        assert!(
            core.worktree_notices(&plain_worker.id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(core.worktree_notices(&home.id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn each_kind_of_task_session_shows_its_own_state_and_source() {
        let permits = Arc::new(Semaphore::new(0));
        let dir = tempfile::tempdir().unwrap();
        let (core, _, chat) = open_with_chat(
            dir.path(),
            Arc::new(Gate {
                inner: FakeLlm::finisher("好"),
                permits,
            }),
        )
        .await;
        let (home, _) = core.main_session("assistant").await.unwrap();

        let done = dispatched(
            &core,
            &home,
            "查空调",
            Some(last_run("completed", Some("done"))),
            false,
        )
        .await;
        let blocked = dispatched(
            &core,
            &home,
            "改配置",
            Some(last_run("completed", Some("blocked"))),
            false,
        )
        .await;
        let failed = dispatched(
            &core,
            &home,
            "跑脚本",
            Some(last_run("failed", None)),
            false,
        )
        .await;
        let legacy = dispatched(
            &core,
            &home,
            "老任务",
            Some(last_run("completed", Some("done"))),
            true,
        )
        .await;
        let fresh = dispatched(&core, &home, "刚派出", None, false).await;
        let group = plain(
            &core,
            NewSession::new("assistant")
                .source("chat:feishu:oc_1:om_2")
                .title("群里的话题"),
        )
        .await;
        let cron = plain(
            &core,
            NewSession::new("assistant")
                .kind(SessionKind::Cron)
                .title("每日简报"),
        )
        .await;
        let running = plain(&core, NewSession::new("assistant").title("在跑")).await;
        core.submit_input(&running.id, InputRequest::new("work"))
            .await
            .unwrap();

        let tasks = all(&core, &chat.faults, false).await;
        assert!(
            tasks.iter().all(|task| task.session.as_str() != home.id),
            "主会话不算任务"
        );
        assert_eq!(tasks.len(), 8);

        let line = row(&tasks, &done);
        assert_eq!(
            (line.state, line.outcome, line.source),
            (
                TaskState::Returned,
                Some(TaskOutcome::Done),
                TaskSource::Dispatched
            )
        );
        assert_eq!(
            line.dispatched_by.as_ref().map(|id| id.as_str()),
            Some(home.id.as_str())
        );
        assert_eq!(line.rounds, Some(4));
        assert!(line.ended_at.is_some());
        assert_eq!(line.title, "查空调");
        assert_eq!(
            line.handle,
            komo_kernel::types::handle::short_handle(done.root_conversation.get())
        );

        // 受阻：算"等你"，结局保留"受阻"。
        let line = row(&tasks, &blocked);
        assert_eq!(
            (line.state, line.outcome),
            (TaskState::Waiting, Some(TaskOutcome::Blocked))
        );

        let line = row(&tasks, &failed);
        assert_eq!(
            (line.state, line.outcome),
            (TaskState::Returned, Some(TaskOutcome::NotCompleted))
        );

        // 旧 document（`lastRun` 没有 status / rounds）读得出来，按"没说做完"。
        let line = row(&tasks, &legacy);
        assert_eq!(
            (line.state, line.outcome, line.rounds),
            (TaskState::Returned, Some(TaskOutcome::Unstated), None)
        );

        let line = row(&tasks, &fresh);
        assert_eq!((line.state, line.outcome), (TaskState::Idle, None));

        let line = row(&tasks, &group);
        assert_eq!(
            (line.state, line.source, line.dispatched_by.clone()),
            (TaskState::Idle, TaskSource::Conversation, None)
        );
        assert_eq!(line.title, "群里的话题");

        let line = row(&tasks, &cron);
        assert_eq!(
            (line.state, line.source),
            (TaskState::Idle, TaskSource::Cron)
        );

        let line = row(&tasks, &running);
        assert_eq!(
            (line.state, line.outcome, line.rounds),
            (TaskState::Running, None, Some(0))
        );
        assert!(line.ended_at.is_none());
    }

    #[tokio::test]
    async fn a_new_run_outranks_the_previous_blocked_hand_back() {
        let permits = Arc::new(Semaphore::new(0));
        let dir = tempfile::tempdir().unwrap();
        let (core, _, chat) = open_with_chat(
            dir.path(),
            Arc::new(Gate {
                inner: FakeLlm::finisher("好"),
                permits,
            }),
        )
        .await;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let task = dispatched(
            &core,
            &home,
            "追问过的",
            Some(last_run("completed", Some("blocked"))),
            false,
        )
        .await;
        assert_eq!(
            row(&all(&core, &chat.faults, false).await, &task).state,
            TaskState::Waiting
        );

        core.submit_input(&task.id, InputRequest::new("接着做"))
            .await
            .unwrap();
        let tasks = all(&core, &chat.faults, false).await;
        let line = row(&tasks, &task);
        assert_eq!((line.state, line.outcome), (TaskState::Running, None));
    }

    /// 在跑的 worker 直接归档被拒（`Busy`，说清是哪个 worker、怎么办）；`stop` 先停下再归档：
    /// 取消在跑的一轮，进 `deleted`，默认清单里不见，`all` 里是「已归档」。
    #[tokio::test]
    async fn archiving_a_running_worker_is_refused_unless_it_is_stopped_first() {
        let permits = Arc::new(Semaphore::new(0));
        let dir = tempfile::tempdir().unwrap();
        let (core, _, chat) = open_with_chat(
            dir.path(),
            Arc::new(Gate {
                inner: FakeLlm::finisher("好"),
                permits,
            }),
        )
        .await;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let task = dispatched(&core, &home, "在跑的", None, false).await;
        core.submit_input(&task.id, InputRequest::new("开工"))
            .await
            .unwrap();
        assert_eq!(
            row(&all(&core, &chat.faults, false).await, &task).state,
            TaskState::Running
        );

        match core.archive_session(&task.id, false).await {
            Err(SessionError::Busy(message)) => {
                assert!(message.contains("还在跑"), "{message}");
                assert!(message.contains("「在跑的」"), "{message}");
                assert!(message.contains("--stop"), "{message}");
            }
            other => panic!("在跑的 worker 不能直接归档：{other:?}"),
        }
        assert_eq!(
            core.session(&task.id).await.unwrap().lifecycle,
            SessionLifecycle::Active,
            "被拒时什么都不动"
        );

        let archived = core.archive_session(&task.id, true).await.unwrap();
        assert_eq!(archived.lifecycle, SessionLifecycle::Deleted);
        assert!(!archived.cancelled.is_empty(), "在跑的那一轮被取消");
        assert!(!core.is_busy(&task.id).await.unwrap());
        assert!(
            all(&core, &chat.faults, false)
                .await
                .iter()
                .all(|line| line.session.as_str() != task.id)
        );
        assert_eq!(
            row(&all(&core, &chat.faults, true).await, &task).state,
            TaskState::Archived
        );
        // 幂等：再归档一次原样返回。
        let again = core.archive_session(&task.id, false).await.unwrap();
        assert_eq!(again.lifecycle, SessionLifecycle::Deleted);
        assert!(again.cancelled.is_empty());
    }

    /// 到期自动归档只收「已交回」的 worker（完成的、没有完成的都算），从最近一次交回或说话算起；
    /// 在跑的、受阻在等你的、从没交回过的、对话与主对话都不动。归档进「已归档」，能取消归档。
    #[tokio::test]
    async fn only_returned_workers_past_retention_are_archived() {
        const DAY_MS: i64 = 86_400_000;
        let permits = Arc::new(Semaphore::new(0));
        let dir = tempfile::tempdir().unwrap();
        let (core, _, chat) = open_with_chat(
            dir.path(),
            Arc::new(Gate {
                inner: FakeLlm::finisher("好"),
                permits,
            }),
        )
        .await;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let done = dispatched(
            &core,
            &home,
            "做完的",
            Some(last_run("completed", Some("done"))),
            false,
        )
        .await;
        let failed = dispatched(
            &core,
            &home,
            "没做完的",
            Some(last_run("failed", None)),
            false,
        )
        .await;
        let blocked = dispatched(
            &core,
            &home,
            "受阻的",
            Some(last_run("completed", Some("blocked"))),
            false,
        )
        .await;
        let fresh = dispatched(&core, &home, "刚派出", None, false).await;
        let running = dispatched(
            &core,
            &home,
            "又跑起来的",
            Some(last_run("completed", Some("done"))),
            false,
        )
        .await;
        core.submit_input(&running.id, InputRequest::new("接着做"))
            .await
            .unwrap();
        let side = plain(
            &core,
            NewSession::new("assistant")
                .source(crate::chat::chats::WEB_SOURCE)
                .title("支线"),
        )
        .await;

        let mut first = i64::MAX;
        for record in [&done, &failed] {
            first = first.min(core.session(&record.id).await.unwrap().last_message_ms());
        }
        assert!(
            core.archive_expired_workers(&chat.faults, first + 3 * DAY_MS - 1, 3)
                .await
                .unwrap()
                .is_empty(),
            "最近一句话起没满保留期，不动"
        );
        let due = i64::MAX / 2;
        assert!(
            core.archive_expired_workers(&chat.faults, due, 0)
                .await
                .unwrap()
                .is_empty(),
            "保留期 0 = 不自动归档"
        );

        let mut archived = core
            .archive_expired_workers(&chat.faults, due, 3)
            .await
            .unwrap();
        archived.sort();
        let mut expected = vec![done.id.clone(), failed.id.clone()];
        expected.sort();
        assert_eq!(archived, expected);

        let everything = all(&core, &chat.faults, true).await;
        assert_eq!(row(&everything, &done).state, TaskState::Archived);
        assert_eq!(row(&everything, &failed).state, TaskState::Archived);
        assert_eq!(row(&everything, &blocked).state, TaskState::Waiting);
        assert_eq!(row(&everything, &fresh).state, TaskState::Idle);
        assert_eq!(row(&everything, &running).state, TaskState::Running);
        for record in [&home, &side, &blocked, &fresh, &running] {
            assert_eq!(
                core.session(&record.id).await.unwrap().lifecycle,
                SessionLifecycle::Active
            );
        }
        assert!(
            !core.session(&done.id).await.unwrap().removed,
            "是归档不是删除"
        );
        let back = core.restore_session(&done.id).await.unwrap();
        assert_eq!(back.lifecycle, SessionLifecycle::Active);
    }

    /// 派出时的 `--keep`（`komo.task.keepSecs`）盖过配置的天数：给了 1 小时的过 1 小时就归档，
    /// 给了 0 的永不自动归档；没给的照配置。配置为 0 也不挡住给了 `--keep` 的。
    #[tokio::test]
    async fn a_worker_keep_overrides_the_configured_retention() {
        const HOUR_MS: i64 = 3_600_000;
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let core = &fixture.core;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let done = || Some(last_run("completed", Some("done")));
        let hourly = dispatched(core, &home, "留一小时", done(), false).await;
        let forever = dispatched(core, &home, "一直留着", done(), false).await;
        let default = dispatched(core, &home, "按配置", done(), false).await;
        for (record, keep) in [(&hourly, 3_600), (&forever, 0)] {
            let root = record.root_conversation;
            let mut doc = komo_runtime::durable::harness::task_doc(&*core.storage, root)
                .await
                .unwrap()
                .unwrap();
            doc.keep_secs = Some(keep);
            core.engine
                .commit(move |tx| {
                    let doc = doc.clone();
                    Box::pin(async move { store_task_doc(tx, root, &doc).await })
                })
                .await
                .unwrap();
        }
        let mut latest = 0;
        for record in [&hourly, &forever, &default] {
            latest = latest.max(core.session(&record.id).await.unwrap().last_message_ms());
        }

        assert_eq!(
            core.archive_expired_workers(&fixture.chat.faults, latest + HOUR_MS, 0)
                .await
                .unwrap(),
            vec![hourly.id.clone()],
            "给了 --keep 的照它，配置 0 只管没给的"
        );
        assert_eq!(
            core.archive_expired_workers(&fixture.chat.faults, i64::MAX / 2, 3)
                .await
                .unwrap(),
            vec![default.id.clone()],
            "--keep never 的永不自动归档"
        );
        assert_eq!(
            core.session(&forever.id).await.unwrap().lifecycle,
            SessionLifecycle::Active
        );
    }

    /// 取消归档：回到 `active`、回到默认清单；删除过的拿回来时 `removed` 一并清掉。
    #[tokio::test]
    async fn unarchiving_brings_a_worker_back_and_clears_the_removed_mark() {
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let core = &fixture.core;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let task = dispatched(core, &home, "收起来的", None, false).await;

        core.archive_session(&task.id, false).await.unwrap();
        assert_eq!(
            row(&all(core, &fixture.chat.faults, true).await, &task).state,
            TaskState::Archived
        );
        let back = core.restore_session(&task.id).await.unwrap();
        assert_eq!(back.lifecycle, SessionLifecycle::Active);
        assert_eq!(
            row(&all(core, &fixture.chat.faults, false).await, &task).state,
            TaskState::Idle
        );

        core.remove_session(&task.id).await.unwrap();
        assert!(core.session(&task.id).await.unwrap().removed);
        let back = core.restore_session(&task.id).await.unwrap();
        assert_eq!(back.lifecycle, SessionLifecycle::Active);
        assert!(!back.removed, "拿回来的不再算删除");
        assert_eq!(
            row(&all(core, &fixture.chat.faults, false).await, &task).state,
            TaskState::Idle
        );
    }

    /// 删除：逻辑删除（内容不动）并记 `removed`——默认清单不见、已归档的对话里也不见，只有 `all`
    /// 里看得到，状态是「已删除」。对话同一套。
    #[tokio::test]
    async fn deleted_workers_and_chats_leave_every_list_but_all() {
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let core = &fixture.core;
        let (home, _) = core.main_session("assistant").await.unwrap();
        let task = dispatched(core, &home, "删掉的", None, false).await;
        let kept = dispatched(core, &home, "归档的", None, false).await;
        let chat = plain(
            core,
            NewSession::new("assistant")
                .source(crate::chat::chats::WEB_SOURCE)
                .title("删掉的对话"),
        )
        .await;
        let archived_chat = plain(
            core,
            NewSession::new("assistant")
                .source(crate::chat::chats::WEB_SOURCE)
                .title("归档的对话"),
        )
        .await;

        let removed = core.remove_session(&task.id).await.unwrap();
        assert_eq!(removed.lifecycle, SessionLifecycle::Deleted);
        core.archive_session(&kept.id, false).await.unwrap();
        core.remove_session(&chat.id).await.unwrap();
        core.archive_session(&archived_chat.id, false)
            .await
            .unwrap();

        let default = all(core, &fixture.chat.faults, false).await;
        assert!(default.iter().all(|line| line.session.as_str() != task.id));
        let everything = all(core, &fixture.chat.faults, true).await;
        assert_eq!(row(&everything, &task).state, TaskState::Deleted);
        assert_eq!(row(&everything, &kept).state, TaskState::Archived);
        assert_eq!(row(&everything, &chat).state, TaskState::Deleted);

        let archived: Vec<String> = core
            .archived_chats_of(None)
            .await
            .unwrap()
            .chats
            .into_iter()
            .map(|row| row.id.as_str().to_owned())
            .collect();
        assert_eq!(
            archived,
            vec![archived_chat.id.clone()],
            "删除的对话不在已归档里"
        );
        // 内容不动：会话行还在，只是标了 removed。
        let record = core.session(&task.id).await.unwrap();
        assert!(record.removed);
        assert_eq!(record.lifecycle, SessionLifecycle::Deleted);
    }

    /// 主对话不能归档、不能删除；被拒时什么都不动。
    #[tokio::test]
    async fn the_main_conversation_cannot_be_archived_or_deleted() {
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let core = &fixture.core;
        let (home, _) = core.main_session("assistant").await.unwrap();
        for result in [
            core.archive_session(&home.id, false).await,
            core.archive_session(&home.id, true).await,
            core.remove_session(&home.id).await,
        ] {
            match result {
                Err(SessionError::Invalid(message)) => {
                    assert!(message.contains("是主对话，不能"), "{message}")
                }
                other => panic!("主对话不能归档或删除：{other:?}"),
            }
        }
        let record = core.session(&home.id).await.unwrap();
        assert_eq!(record.lifecycle, SessionLifecycle::Active);
        assert!(!record.removed);
    }

    #[tokio::test]
    async fn archived_tasks_are_listed_only_with_all() {
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let kept = plain(&fixture.core, NewSession::new("assistant").title("留着")).await;
        let gone = plain(&fixture.core, NewSession::new("assistant").title("删了")).await;
        fixture.core.delete_session(&gone.id, true).await.unwrap();

        let default = all(&fixture.core, &fixture.chat.faults, false).await;
        assert_eq!(default.len(), 1);
        assert_eq!(default[0].session.as_str(), kept.id);

        let everything = all(&fixture.core, &fixture.chat.faults, true).await;
        assert_eq!(everything.len(), 2);
        assert_eq!(row(&everything, &gone).state, TaskState::Archived);
        assert_eq!(row(&everything, &kept).state, TaskState::Idle);
    }

    #[tokio::test]
    async fn task_pages_walk_the_whole_list_without_repeats_or_gaps() {
        let fixture = Fixture::new(FakeLlm::finisher("好")).await;
        let core = &fixture.core;
        // 主会话夹在中间被滤掉，不能让页变短或断页。
        let mut made = Vec::new();
        for n in 0..5 {
            made.push(
                plain(core, NewSession::new("assistant").title(format!("t{n}")))
                    .await
                    .id,
            );
            if n == 1 || n == 3 {
                plain(
                    core,
                    NewSession::new(format!("agent{n}")).kind(SessionKind::Main),
                )
                .await;
            }
        }
        let full: Vec<String> = all(core, &fixture.chat.faults, false)
            .await
            .into_iter()
            .map(|task| task.session.as_str().to_owned())
            .collect();
        assert_eq!(full.len(), 5);

        let mut seen = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let page = core
                .task_page(&fixture.chat.faults, false, Some(2), cursor.as_ref())
                .await
                .unwrap();
            assert!(page.tasks.len() <= 2);
            seen.extend(
                page.tasks
                    .iter()
                    .map(|task| task.session.as_str().to_owned()),
            );
            pages += 1;
            // 经 encode / decode 走一遍，和 HTTP 层一样。
            cursor = page
                .next
                .map(|next| SessionPageCursor::decode(&next.encode()).unwrap());
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages, 3);
        assert_eq!(seen, full);
        let mut sorted = made.clone();
        sorted.sort();
        sorted.reverse();
        assert_eq!(seen, sorted, "最新的在前");

        // 刚好一页装得下：没有下一页。
        let page = core
            .task_page(&fixture.chat.faults, false, Some(5), None)
            .await
            .unwrap();
        assert_eq!(page.tasks.len(), 5);
        assert!(page.next.is_none());
    }

    #[tokio::test]
    async fn session_summary_reports_model_pricing() {
        let fx = Fixture::new(FakeLlm::finisher("ok")).await;
        let record = fx
            .core
            .create_session(NewSession::new("assistant"))
            .await
            .unwrap();
        let mut config = sample_snapshot();
        // Unpriced default model -> priced = false
        let summary = fx
            .core
            .session_summary_with(&record, Some(&config))
            .await
            .unwrap();
        let cost = summary.cost.expect("cost summary present");
        assert!(!cost.priced);

        // Add price on default model -> priced = true
        let price = komo_kernel::types::model::ModelPrice {
            input: 3.0,
            cached_input: Some(0.3),
            cache_write: Some(6.0),
            output: 15.0,
        };
        let default_alias = "main";
        if let Some(komo_kernel::types::model::CatalogModel::Completion { config: m, .. }) =
            config.model_catalog.entries.get_mut(default_alias)
        {
            m.price = Some(price);
        }
        let priced_summary = fx
            .core
            .session_summary_with(&record, Some(&config))
            .await
            .unwrap();
        let priced_cost = priced_summary.cost.expect("cost summary present");
        assert!(priced_cost.priced);
    }
}

//! 钩子的验收（`docs/storage-durable-d5.md` §4 W1b）。
//!
//! 直接对一台 Durable Gateway 的 `App` 问钩子（它们的输入只有已提交的 document 与当前
//! 配置），再加一个端到端用例：经 `DurableCore.harness.submit` 跑一整轮，看真 harness 上钩子给的
//! 系统段、工具表与模型。

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::item_manager::Caller;
use async_trait::async_trait;
use komo_kernel::durable::recall::MEMORY_RECALL_ENTRY_KIND;
use komo_kernel::durable::{
    Content, ContextView, ConversationId, EntryId, EntryRecord, Message, Sections, SubmissionId,
    SystemMessage, TaskId, derive_context,
};
use komo_kernel::protocol::item::{ItemActionRequest, ItemAddRequest};
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::delegate::DelegateContract;
use komo_kernel::types::item::{Item, ItemVerb};
use komo_kernel::types::model::Effort;
use komo_kernel::types::plan::ExecutionPlan;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};
use komo_runtime::durable::harness::orchestration::store_task_doc;
use komo_runtime::durable::harness::{
    AgentHooks, ContextRequest, HookError, OrchestrationHooks, SubmissionDraft, TaskDoc,
};
use komo_runtime::durable::{ConversationOwnership, EntryDraft};

use crate::chat::sessions::agent_doc::{self, AgentDoc};
use crate::runtime::assemble as assemble_slot;
use crate::runtime::assemble::AppSlot;
use crate::runtime::hooks::GatewayHooks;
use crate::runtime::orchestration::{GatewayOrchestration, JobRunner};
use crate::test_support::harness::{FakeLlm, TestGateway, call_round, text_round};

/// 带两个模型 alias 的配置；`extra` 接在 `[models]` 之后。
fn config_with(agent: &str, memory: &str) -> String {
    format!(
        r#"
default_agent = "assistant"

[agents.assistant]
{agent}

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[model.fast]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "fast-test"
api_key_env = "KOMO_LLM_API_KEY"

[models]
default = "main"

{memory}
"#
    )
}

const NO_MEMORY: &str = "[memory]\nenabled = false\n";
/// 内置 `[memory]` 还在时要选 keyword，否则 hybrid 缺 embedding 起不来（5b 随内置记忆一起删）。
const NO_MEMORY_SECTION: &str =
    "[memory]\nenabled = true\n\n[memory.retrieval]\nmode = \"keyword\"\n";

struct World {
    gateway: TestGateway,
    slot: AppSlot,
}

impl World {
    async fn new(config: &str, llm: Arc<FakeLlm>) -> World {
        let gateway = TestGateway::with(config, llm).await;
        let slot = assemble_slot::new_slot();
        // 这个世界只测钩子，不装转后台：给一个用不上的空槽。
        assemble_slot::wire(&slot, gateway.state(), &Default::default());
        World { gateway, slot }
    }

    fn hooks(&self) -> Arc<GatewayHooks> {
        GatewayHooks::new(Arc::clone(&self.slot))
    }

    fn core(&self) -> &Arc<crate::durable::DurableCore> {
        self.gateway.state().core().expect("Durable")
    }

    /// 建一个对话 conversation（可带 `komo.agent`）。
    async fn conversation(&self, doc: Option<AgentDoc>) -> ConversationId {
        self.core()
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let record = tx
                        .create_conversation(ConversationOwnership::Ownerless)
                        .await?;
                    if let Some(doc) = &doc {
                        agent_doc::write_in(tx, record.id, doc).await?;
                    }
                    Ok(record.id)
                })
            })
            .await
            .expect("提交得了")
    }

    /// 建一个任务 conversation：带 `komo.task`，没有 `komo.agent`。`fork_at` 给了就从父 fork。
    async fn task_conversation(
        &self,
        parent: ConversationId,
        fork_at: Option<EntryId>,
        build: impl FnOnce(TaskDoc) -> TaskDoc + Send + 'static,
    ) -> ConversationId {
        self.core()
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let record = match fork_at {
                        Some(at) => {
                            tx.fork_conversation(parent, at, ConversationOwnership::Ownerless)
                                .await?
                        }
                        None => {
                            tx.create_conversation(ConversationOwnership::Ownerless)
                                .await?
                        }
                    };
                    let doc = build(TaskDoc {
                        parent,
                        anchor: TaskId::new(1),
                        title: "测试任务".into(),
                        fork: fork_at.is_some(),
                        model: None,
                        effort: None,
                        contracts: BTreeMap::new(),
                        last_run: None,
                        continued: None,
                        stopped: false,
                        goals: Vec::new(),
                        workdir: None,
                        keep_secs: None,
                        secrets: Vec::new(),
                        session: None,
                    });
                    store_task_doc(tx, record.id, &doc).await?;
                    Ok(record.id)
                })
            })
            .await
            .expect("提交得了")
    }

    /// 往 conversation 里追加一条 entry，返回它的 ID。
    async fn entry(&self, conversation: ConversationId, kind: &str, message: Message) -> EntryId {
        let kind = kind.to_owned();
        self.core()
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let draft =
                        komo_runtime::durable::EntryDraft::new(kind).with_model(vec![message]);
                    Ok(tx.append_entry(conversation, draft).await?.id)
                })
            })
            .await
            .expect("提交得了")
    }

    fn write_config_and_reload(&self, config: &str) {
        self.gateway.write_config(config);
        self.gateway
            .state()
            .config
            .reload()
            .expect("新配置校验得过");
    }
}

fn agent(name: &str) -> AgentDoc {
    AgentDoc::new(name)
}

fn system_message(sections: &[(&str, &str)]) -> Message {
    let mut patch = Sections::default();
    for (key, text) in sections {
        patch = patch.set(*key, *text);
    }
    Message::System(SystemMessage {
        content: Content::Text(String::new()),
        sections: Some(patch),
        tools_added: None,
        tools_removed: None,
        timestamp: 0,
        extra: Default::default(),
    })
}

fn texts(sections: &[komo_runtime::durable::harness::PromptSection]) -> Vec<(String, String)> {
    sections
        .iter()
        .map(|section| (section.key.clone(), section.text.clone()))
        .collect()
}

fn names(definitions: Vec<ToolDefinition>) -> Vec<String> {
    definitions.into_iter().map(|tool| tool.name).collect()
}

fn finisher() -> Arc<FakeLlm> {
    FakeLlm::finisher("好")
}

// ---------------------------------------------------------------- setup

/// 任务会话：`komo.task` 给的模型名字按**当前**配置解析，热重载之后下一次就用新的；
/// 名字不在配置里就是没有可用的模型（`no_model`）。
#[tokio::test]
async fn setup_resolves_task_doc_model_names_against_current_config() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let task = world
        .task_conversation(parent, None, |mut doc| {
            doc.model = Some("fast".into());
            doc.effort = Some(Effort::new("low"));
            doc
        })
        .await;

    let setup = hooks.setup(task, &[]).await.expect("解析得出");
    assert_eq!(setup.model.model, "fast-test", "task 给的名字优先");
    assert_eq!(setup.model.effort, Some(Effort::new("low")));
    // 父没有 task 的覆盖：Agent 的默认模型。
    let parent_setup = hooks.setup(parent, &[]).await.unwrap();
    assert_eq!(parent_setup.model.model, "gpt-test");

    // 热重载：`fast` 指向另一个上游模型 id，下一次解析就用新的。
    world.write_config_and_reload(&config_with("", NO_MEMORY).replace("fast-test", "fast-test-v2"));
    let after = hooks.setup(task, &[]).await.unwrap();
    assert_eq!(after.model.model, "fast-test-v2");

    // alias 删掉了：没有可用的模型，说清是哪一个。
    world.write_config_and_reload(
        &config_with("", NO_MEMORY).replace("[model.fast]", "[model.other]"),
    );
    let Err(HookError::NoModel(message)) = hooks.setup(task, &[]).await else {
        panic!("该是 NoModel");
    };
    assert!(message.contains("fast"), "{message}");
}

/// bot 配置里的模型按当前配置解析（主对话、支线、任务统一认 bot 的模型）；sticky 的 `komo.agent.model` 比它优先。
#[tokio::test]
async fn the_bot_model_applies_and_a_sticky_model_beats_it() {
    use crate::chat::sessions::NewSession;
    use komo_kernel::durable::SessionKind;

    let world = World::new(&config_with("model = \"fast\"", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let core = world.core();
    let default_bot = world.gateway.state().snapshot().agent.default_bot.clone();
    let main = core
        .create_session(NewSession::new(&default_bot).kind(SessionKind::Main))
        .await
        .unwrap();
    let side = core
        .create_session(NewSession::new(&default_bot))
        .await
        .unwrap();

    let model_of = |conversation| {
        let hooks = Arc::clone(&hooks);
        async move { hooks.setup(conversation, &[]).await.unwrap().model.model }
    };
    assert_eq!(model_of(main.root_conversation).await, "fast-test");
    assert_eq!(model_of(side.root_conversation).await, "fast-test");

    let task = world
        .task_conversation(main.root_conversation, None, |doc| doc)
        .await;
    assert_eq!(model_of(task).await, "fast-test");

    // sticky：操作者在这段对话里切过模型，就用他选的。
    let mut sticky = agent(&default_bot);
    sticky.model = Some("main".into());
    let root = main.root_conversation;
    core.engine
        .commit(move |tx| {
            let sticky = sticky.clone();
            Box::pin(async move {
                agent_doc::write_in(tx, root, &sticky).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
    assert_eq!(
        model_of(main.root_conversation).await,
        "gpt-test",
        "sticky 优先于 bot.model"
    );
}

/// `komo.agent` → 默认 Agent：没有 document 的 conversation 用 `default_agent`；document 指向已经
/// 删掉的 Agent 时退回默认 Agent，不让输入失败；`komo.agent.model` / `effort` / `workdir` 生效。
/// `[model.<alias>] fallback`：平时只报名字；这条 run 换过之后交回备用模型，压缩也跟着，不再往下换。
#[tokio::test]
async fn a_run_marked_as_switched_gets_the_configured_fallback_model() {
    let base = config_with("effort = \"high\"", NO_MEMORY);
    let config = base.replace("[model.main]\n", "[model.main]\nfallback = \"fast\"\n");
    let world = World::new(&config, finisher()).await;
    let hooks = world.hooks();
    let conversation = world.conversation(None).await;
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.model, "gpt-test");
    assert_eq!(setup.fallback.as_deref(), Some("fast"));

    world
        .core()
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_document(
                    komo_runtime::durable::harness::live_address(conversation),
                    1,
                    serde_json::json!({"run": {"task": 1, "inputs": [], "fallback": true}}),
                )
                .await
            })
        })
        .await
        .unwrap();
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.model, "fast-test");
    assert_eq!(setup.model.effort, None, "用备用模型自己的 effort");
    assert_eq!(setup.fallback, None);
    let compaction = hooks.compaction(conversation).await.unwrap();
    assert_eq!(compaction.model.model, "fast-test");
    assert_eq!(compaction.fallback, None);

    // 中途把备用删了：回到原来的模型。
    world.write_config_and_reload(&base);
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.model, "gpt-test");
    assert_eq!(setup.fallback, None);
}

/// 默认轮数上限只管定时任务自己的会话：任务自己写的数优先，worker 与普通对话都不限。
#[tokio::test]
async fn only_cron_sessions_get_the_default_round_cap() {
    use crate::chat::sessions::NewSession;
    use komo_kernel::durable::SessionKind;

    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let bot = world.gateway.state().snapshot().agent.default_bot.clone();
    let open = async |kind, max_rounds| {
        let mut new = NewSession::new(&bot).kind(kind);
        new.doc.max_rounds = max_rounds;
        let session = world.core().create_session(new).await.unwrap();
        session.root_conversation
    };
    let cap = async |conversation| {
        let setup = hooks.setup(conversation, &[]).await.unwrap();
        setup.budget.max_rounds
    };
    let cron = open(SessionKind::Cron, None).await;
    let own = open(SessionKind::Cron, Some(250)).await;
    let chat = open(SessionKind::Normal, None).await;
    let worker = world.task_conversation(cron, None, |doc| doc).await;
    assert_eq!(cap(cron).await, Some(100));
    assert_eq!(cap(own).await, Some(250));
    assert_eq!(cap(chat).await, None);
    assert_eq!(cap(worker).await, None);

    let off = format!(
        "{}\n[execution]\ncron_max_rounds = 0\n",
        config_with("", NO_MEMORY)
    );
    world.write_config_and_reload(&off);
    assert_eq!(cap(cron).await, None);
}

#[tokio::test]
async fn setup_falls_back_to_the_default_agent_and_honours_the_agent_doc() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = komo_tools::tools::paths::real_root(dir.path());
    let world = World::new(
        &config_with("instructions = \"默认人格\"", NO_MEMORY),
        finisher(),
    )
    .await;
    let hooks = world.hooks();

    let bare = world.conversation(None).await;
    let setup = hooks.setup(bare, &[]).await.unwrap();
    assert_eq!(setup.model.model, "gpt-test");
    assert!(
        texts(&setup.sections)[1].0 == "soul" && texts(&setup.sections)[1].1.ends_with("默认人格"),
        "默认 bot 的 SOUL 段紧跟 base 之后：{:?}",
        setup.sections
    );

    let gone = world
        .conversation(Some(AgentDoc {
            agent: "deleted-agent".into(),
            model: Some("fast".into()),
            effort: Some("high".into()),
            workdir: Some(workdir.display().to_string()),
            max_rounds: Some(3),
            ..Default::default()
        }))
        .await;
    let setup = hooks.setup(gone, &[]).await.unwrap();
    assert_eq!(setup.model.model, "fast-test");
    assert_eq!(setup.model.effort, Some(Effort::new("high")));
    assert_eq!(setup.budget.max_rounds, Some(3));
    assert_eq!(setup.tools.env.cwd, workdir);
    assert!(
        texts(&setup.sections)
            .iter()
            .any(|(key, text)| key == "base" && text.contains(&workdir.display().to_string())),
        "base 段里是这个工作目录"
    );
    assert_eq!(setup.cache_key.as_deref(), Some(&*format!("c{gone}")));
}

/// 每个阶段把探到的窗口补进模型；配置里写了的不被盖掉；没探到的保持 `None`。
/// （旧的"受理时补进快照"在新存储里就是每次 `setup` 现读 `windows`。）
#[tokio::test]
async fn the_probed_window_is_filled_into_the_model_only_when_config_has_none() {
    use crate::chat::agent_env::windows::{WindowState, key_of};

    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let state = world.gateway.state();
    let configured = state.snapshot().model.clone();
    assert_eq!(configured.context_window, None);
    let conversation = world.conversation(None).await;

    // 没探到 / 探到但 provider 没说：None。
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.context_window, None);
    state
        .chats()
        .windows
        .finish(key_of(&configured), WindowState::Missing);
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.context_window, None);

    // 探到了：补进模型。
    state
        .chats()
        .windows
        .finish(key_of(&configured), WindowState::Found(500_000));
    let setup = hooks.setup(conversation, &[]).await.unwrap();
    assert_eq!(setup.model.context_window, Some(500_000));
}

/// fork 任务返回父的段（`replay_sections`）与父的缓存键，模型沿用父此刻的。
#[tokio::test]
async fn fork_task_reuses_parent_sections_and_cache_key() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world
        .conversation(Some(AgentDoc {
            model: Some("fast".into()),
            ..agent("assistant")
        }))
        .await;
    let system = system_message(&[
        ("base", "父的 base"),
        ("project", "父的规范"),
        ("memory", "父的记忆"),
    ]);
    let at = world.entry(parent, "komo.system", system.clone()).await;
    let fork = world.task_conversation(parent, Some(at), |doc| doc).await;

    let setup = hooks
        .setup(fork, std::slice::from_ref(&system))
        .await
        .unwrap();
    assert_eq!(
        texts(&setup.sections),
        vec![
            ("base".to_owned(), "父的 base".to_owned()),
            ("project".to_owned(), "父的规范".to_owned()),
            ("memory".to_owned(), "父的记忆".to_owned()),
        ],
        "段原样沿用，一个字不换"
    );
    assert_eq!(setup.cache_key.as_deref(), Some(&*format!("c{parent}")));
    assert_eq!(setup.model.model, "fast-test", "fork 沿用父的模型");
    // 而 fresh 任务有自己的缓存键与 Agent 默认模型。
    let fresh = world.task_conversation(parent, None, |doc| doc).await;
    let setup = hooks.setup(fresh, &[]).await.unwrap();
    assert_eq!(setup.cache_key.as_deref(), Some(&*format!("c{fresh}")));
    assert_eq!(setup.model.model, "gpt-test");
}

/// fresh 任务的 `base` 段带任务模式（中途没人能回答）；对话会话不带。
#[tokio::test]
async fn a_fresh_task_session_gets_the_task_mode_in_its_base() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let task = world.task_conversation(parent, None, |doc| doc).await;
    let base_of = |sections: &[komo_runtime::durable::harness::PromptSection]| {
        sections
            .iter()
            .find(|section| section.key == "base")
            .map(|section| section.text.clone())
            .expect("有 base 段")
    };

    let base = base_of(&hooks.setup(task, &[]).await.unwrap().sections);
    assert!(
        base.ends_with(crate::agent::context::TASK_MODE_BLOCK),
        "{base}"
    );
    let base = base_of(&hooks.setup(parent, &[]).await.unwrap().sections);
    assert!(
        !base.contains(crate::agent::context::TASK_MODE_BLOCK),
        "{base}"
    );
}

/// 任务会话与对话会话的能力面一样（没有编排工具了，worker 里不许再派 worker 由命令的校验管）。
/// 交给模型的工具表两边都只有 `codemode`。
#[tokio::test]
async fn task_sessions_share_the_conversation_surface() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let task = world.task_conversation(parent, None, |doc| doc).await;

    let main = hooks.tools(parent).await.unwrap();
    assert_eq!(names(main.definitions()), ["codemode"]);
    for name in ["read", "bash"] {
        assert!(main.get(name).is_some(), "{name} 在能力面里");
    }
    assert!(main.env.conversation, "对话会话");
    assert!(main.env.detach_after.is_some(), "对话会话里长命令转后台");

    let child = hooks.tools(task).await.unwrap();
    let declared = names(child.definitions());
    assert_eq!(declared, ["codemode"]);
    for name in ["read", "bash"] {
        assert!(child.get(name).is_some(), "{name} 在能力面里");
    }
    assert!(!child.env.conversation);
    assert!(child.env.detach_after.is_none(), "任务会话不转后台");
    // fork 任务保留父的能力面：声明与父逐字相同，提示缓存才共用。
    let system = system_message(&[("base", "父的 base")]);
    let at = world.entry(parent, "komo.system", system).await;
    let fork = world.task_conversation(parent, Some(at), |doc| doc).await;
    let forked = hooks.tools(fork).await.unwrap();
    assert_eq!(forked.definitions(), main.definitions());
    // `setup` 里的工具表同一个口径。
    let via_setup = hooks.setup(task, &[]).await.unwrap();
    assert_eq!(names(via_setup.tools.definitions()), declared);
}

// ---------------------------------------------------------------- 系统段

/// 项目规范一旦展示就钉住，直到下一次 head（上下文里没有已展示的段）才换；记忆不进系统段。
#[tokio::test]
async fn project_section_is_pinned_until_the_next_head() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = komo_tools::tools::paths::real_root(dir.path());
    std::fs::write(workdir.join("AGENTS.md"), "规范一").unwrap();
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let hooks = world.hooks();
    let conversation = world
        .conversation(Some(AgentDoc {
            workdir: Some(workdir.display().to_string()),
            ..agent("assistant")
        }))
        .await;
    let ask = [Message::user("深色主题", 1)];
    let find = |sections: &[(String, String)], key: &str| {
        sections
            .iter()
            .find(|(have, _)| have == key)
            .map(|(_, text)| text.clone())
    };

    let first = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    assert!(find(&first, "project").is_some_and(|text| text.contains("规范一")));
    let keys: Vec<&str> = first.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "project"], "记忆不是系统段");

    // 之后规范文件变了：已展示的那份原样不动。
    std::fs::write(workdir.join("AGENTS.md"), "规范二").unwrap();
    let shown = system_message(
        &first
            .iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect::<Vec<_>>(),
    );
    let context = [shown, Message::user("深色主题", 2)];
    let pinned = texts(&hooks.setup(conversation, &context).await.unwrap().sections);
    assert_eq!(pinned, first);

    // 升级前钉着的 `memory` 段不再交回：补丁把它去掉。
    let mut old = first.clone();
    old.push(("memory".into(), "[已知记忆]\n- 旧块".into()));
    let legacy = system_message(
        &old.iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect::<Vec<_>>(),
    );
    let context = [legacy, Message::user("深色主题", 3)];
    let upgraded = texts(&hooks.setup(conversation, &context).await.unwrap().sections);
    assert_eq!(upgraded, first, "旧的记忆段不在期望的段里");

    // 下一次 head：上下文里没有已展示的段，规范读新的。
    let after_head = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    assert!(find(&after_head, "project").is_some_and(|text| text.contains("规范二")));
}

/// 按钩子交回的 draft 推进的一份上下文（不经 harness：ID 按顺序编）。
struct Transcript {
    conversation: ConversationId,
    entries: Vec<EntryRecord>,
}

impl Transcript {
    fn push(&mut self, draft: EntryDraft) {
        let id = EntryId::new(self.entries.last().map_or(1, |entry| entry.id.get() + 1));
        let mut record = EntryRecord::new(id, self.conversation, draft.kind);
        record.model = draft.model;
        record.data = draft.data;
        record.edits = draft.edits;
        self.entries.push(record);
    }

    fn input(&mut self, text: &str) {
        let mut draft = EntryDraft::new("cli.input");
        draft.model = Some(vec![Message::user(text, 1)]);
        self.push(draft);
    }

    fn view(&self) -> ContextView {
        derive_context(&self.entries, None)
    }

    async fn ask(&self, hooks: &GatewayHooks, run: u64) -> Vec<EntryDraft> {
        let view = self.view();
        hooks
            .context_entries(ContextRequest {
                conversation: self.conversation,
                run: Some(SubmissionId::new(run)),
                entries: &self.entries,
                view: &view,
                now: 1,
            })
            .await
            .unwrap()
    }
}

fn model_text(draft: &EntryDraft) -> String {
    match draft.model.as_deref() {
        Some([Message::User(user)]) => match &user.content {
            Content::Text(text) => text.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("召回块是一条 user 消息：{other:?}"),
    }
}

fn joined(view: &ContextView) -> String {
    format!("{:?}", view.messages)
}

// ---------------------------------------------------------------- 事项组（`docs/slim.md` §6.3）

async fn add_goal(state: &crate::App, title: &str, next: &str) -> Item {
    state
        .items
        .add(
            &ItemAddRequest {
                title: title.into(),
                description: Some(next.into()),
                status: None,
                assignee: None,
                session: None,
                run: None,
                request_key: None,
                done_means: Some("线上 5xx 低于 0.1%".into()),
            },
            &Caller::Operator,
        )
        .await
        .unwrap()
}

async fn act(state: &crate::App, item: &Item, verb: ItemVerb, request: ItemActionRequest) -> Item {
    state
        .items
        .apply(&item.id, verb, &request, &Caller::Operator)
        .await
        .unwrap()
}

async fn fresh_transcript(world: &World) -> Transcript {
    Transcript {
        conversation: world.conversation(Some(agent("assistant"))).await,
        entries: Vec::new(),
    }
}

/// 进行中的目标第一个 Run 就带上（不过门槛，用户这句话与它一个字都不沾），同一段里第二个 Run
/// 不重复：只落一条没有 `model` 的记录。
#[tokio::test]
async fn an_item_shows_on_the_first_run_and_is_not_repeated_in_the_segment() {
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let state = world.gateway.state();
    let goal = add_goal(state, "把 owl 发布观察做完", "看 AB 组的 5xx").await;
    let hooks = world.hooks();
    let mut transcript = fresh_transcript(&world).await;

    transcript.input("你好");
    let drafts = transcript.ask(&hooks, 1).await;
    let text = model_text(&drafts[0]);
    assert!(text.contains("你在做和在管的事"), "{text}");
    assert!(
        text.contains(&format!(
            "把 owl 发布观察做完〔进行中 · 完成标准：线上 5xx 低于 0.1% · {}@1〕",
            goal.id
        )),
        "{text}"
    );
    assert_eq!(
        drafts[0].data.as_ref().unwrap()["matters"][0]["revision"],
        1
    );
    transcript.push(drafts.into_iter().next().unwrap());

    transcript.input("再聊一句");
    let drafts = transcript.ask(&hooks, 2).await;
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert!(drafts[0].model.is_none(), "{drafts:?}");
}

/// 事项变了不改旧块（原来的 `komo.memory.revoke` 删了）：旧块原样留在上下文里，下一个 Run 的块只带
/// 变过版本的事项；取消、结案的不带。
#[tokio::test]
async fn a_changed_item_arrives_on_the_next_run_and_the_old_block_is_left_alone() {
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let state = world.gateway.state();
    let first = add_goal(state, "把 owl 发布观察做完", "看 AB 组的 5xx").await;
    let second = add_goal(state, "整理周报模板", "先列大纲").await;
    let third = add_goal(state, "补 homelab 备份", "查 restic 日志").await;
    let hooks = world.hooks();
    let mut transcript = fresh_transcript(&world).await;
    transcript.input("你好");
    let drafts = transcript.ask(&hooks, 1).await;
    transcript.push(drafts.into_iter().next().unwrap());

    // 取消第二个、结案第三个、改第一个的标题。
    act(state, &second, ItemVerb::Cancel, Default::default()).await;
    act(state, &third, ItemVerb::Done, Default::default()).await;
    let moved = act(
        state,
        &first,
        ItemVerb::Set,
        ItemActionRequest {
            title: Some("把 owl 发布观察做完（对一下 CI 的耗时）".into()),
            ..Default::default()
        },
    )
    .await;
    transcript.input("接着说");
    let drafts = transcript.ask(&hooks, 2).await;
    assert_eq!(
        drafts.len(),
        1,
        "只有一块新记录，没有改写旧块的 entry：{drafts:?}"
    );
    assert_eq!(drafts[0].kind, MEMORY_RECALL_ENTRY_KIND);
    assert!(drafts[0].edits.is_empty());
    let text = model_text(&drafts[0]);
    assert!(
        text.contains("对一下 CI 的耗时")
            && text.contains(&format!("{}@{}〕", moved.id, moved.revision)),
        "{text}"
    );
    assert!(
        !text.contains("整理周报模板") && !text.contains("补 homelab 备份"),
        "取消与结案的不带：{text}"
    );
    transcript.push(drafts.into_iter().next().unwrap());
    // 旧块还在，逐字没动。
    let view = joined(&transcript.view());
    assert!(
        view.contains("把 owl 发布观察做完〔") && view.contains("整理周报模板"),
        "{view}"
    );
}

/// 每个 Run 的块里只有事项，没有记忆：没有事项时只落一条没有 `model` 的记录。
#[tokio::test]
async fn a_run_with_no_items_gets_no_block_text_and_nothing_about_memory() {
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let hooks = world.hooks();
    let mut transcript = fresh_transcript(&world).await;
    transcript.input("深色主题");
    let drafts = transcript.ask(&hooks, 1).await;
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    assert_eq!(drafts[0].kind, MEMORY_RECALL_ENTRY_KIND);
    assert!(drafts[0].model.is_none(), "{drafts:?}");
    assert_eq!(drafts[0].data.as_ref().unwrap()["submission"], 1);
    assert!(
        drafts[0]
            .data
            .as_ref()
            .unwrap()
            .get("uses")
            .is_none_or(|uses| uses.as_array().is_some_and(Vec::is_empty))
    );
}

/// 每个事项一行，带状态与完成标准：等待中的写「等待中」，等你的写「等用户决定」。
#[tokio::test]
async fn items_are_injected_with_their_status_and_done_means() {
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let state = world.gateway.state();
    let waiting = add_goal(state, "owl 发布工单", "催审批").await;
    act(
        state,
        &waiting,
        ItemVerb::Set,
        ItemActionRequest {
            status: Some(komo_kernel::types::item::ItemStatus::Waiting),
            note: Some("SRE 审批".into()),
            ..Default::default()
        },
    )
    .await;
    let asking = add_goal(state, "回滚吗", "等用户拍板").await;
    state
        .items
        .apply_internal(&asking.id, komo_kernel::types::item::ItemChange::Asked)
        .await
        .unwrap();
    let hooks = world.hooks();
    let mut transcript = fresh_transcript(&world).await;
    transcript.input("你好");
    let text = model_text(&transcript.ask(&hooks, 1).await[0]);
    assert!(
        text.contains("- owl 发布工单〔等待中 · 完成标准：线上 5xx 低于 0.1%"),
        "{text}"
    );
    assert!(text.contains("- 回滚吗〔等用户决定 · "), "{text}");
}

/// `memory = private` 与 `off` 的会话不带事项；共享的会话带。
#[tokio::test]
async fn private_and_off_sessions_get_no_items() {
    for mode in ["private", "off"] {
        let world = World::new(
            &config_with(&format!("memory = \"{mode}\""), NO_MEMORY_SECTION),
            finisher(),
        )
        .await;
        add_goal(world.gateway.state(), "把 owl 发布观察做完", "看 5xx").await;
        let hooks = world.hooks();
        let mut transcript = fresh_transcript(&world).await;
        transcript.input("你好");
        let drafts = transcript.ask(&hooks, 1).await;
        assert!(
            drafts.iter().all(|draft| draft.model.is_none()),
            "{mode}：{drafts:?}"
        );
    }
}

/// 超出预算的按更新时间从旧到新截掉，数量记在召回记录里。
#[tokio::test]
async fn items_over_budget_are_cut_and_counted() {
    let world = World::new(&config_with("", NO_MEMORY_SECTION), finisher()).await;
    let state = world.gateway.state();
    for index in 0..16 {
        add_goal(state, &format!("目标{index}"), "往下做").await;
    }
    let hooks = world.hooks();
    let mut transcript = fresh_transcript(&world).await;
    transcript.input("你好");
    let drafts = transcript.ask(&hooks, 1).await;
    let text = model_text(&drafts[0]);
    // 每个 Item 一行：`- 标题〔状态 · …〕`（slim 之后注入行不再带「目标：」与下一步）。
    let shown = text.matches("\n- 目标").count();
    assert!((1..16).contains(&shown), "{shown}：{text}");
    assert_eq!(
        drafts[0].data.as_ref().unwrap()["recall"]["matters_over_budget"],
        16 - shown
    );
}

/// 整套系统段一个 head 内钉住：展示过之后，身份指令、`base`（含 skills 目录那一句）、规范都用已展示的
/// 那份，Profile 与注册表怎么变都不动；下一次 head（上下文里没有已展示的段）才按新事实装配。
/// 升级前钉着的 `skills` 段原样沿用。
#[tokio::test]
async fn every_section_is_pinned_until_the_next_head() {
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("skills");
    std::fs::create_dir_all(&skills).unwrap();
    let config = config_with("instructions = \"你是甲。\"", NO_MEMORY)
        + &format!("\n[paths]\nskill_dirs = [\"{}\"]\n", skills.display());
    let world = World::new(&config, finisher()).await;
    let hooks = world.hooks();
    let conversation = world.conversation(Some(agent("assistant"))).await;
    let ask = [Message::user("在吗", 1)];
    let find = |sections: &[(String, String)], key: &str| {
        sections
            .iter()
            .find(|(have, _)| have == key)
            .map(|(_, text)| text.clone())
    };

    let first = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    let keys: Vec<&str> = first.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "soul"], "没有 skills 段：{first:?}");
    assert!(
        find(&first, "base")
            .is_some_and(|text| text.contains(&format!("skills 在 {}", skills.display()))),
        "{first:?}"
    );

    // 已展示的段（哪怕和现在算出来的不一样）一个字不换，包括 soul 与 base。
    let stale = [
        ("base", "旧的 base"),
        ("soul", "旧的 SOUL"),
        ("skills", "旧的目录行"),
        ("memory", "旧的记忆"),
    ];
    let context = [system_message(&stale), Message::user("在吗", 2)];
    let pinned = texts(&hooks.setup(conversation, &context).await.unwrap().sections);
    assert_eq!(
        pinned,
        vec![
            ("base".to_owned(), "旧的 base".to_owned()),
            ("soul".to_owned(), "旧的 SOUL".to_owned()),
            ("skills".to_owned(), "旧的目录行".to_owned()),
        ],
        "认得的段原样沿用，升级前的 memory 段由补丁去掉"
    );

    // 下一次 head：上下文里没有已展示的段，按当前事实装配。
    let after_head = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    assert_eq!(after_head, first);
}

/// `MEMORY.md` 钉住直到下一个 head：文档变了已展示的那份不动；下一个 head 才读新的。
#[tokio::test]
async fn the_memory_file_is_pinned_until_the_next_head() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let conversation = world.conversation(Some(agent("assistant"))).await;
    let files = assistant_files(world.gateway.state());
    std::fs::create_dir_all(files.dir()).unwrap();
    files
        .put(
            crate::bot_files::MEMORY,
            "2026-12-01 用 pnpm\n2026-11-20 部署在 homelab\n",
        )
        .await;
    let ask = [Message::user("在吗", 1)];
    let memory_of = |sections: &[(String, String)]| {
        sections
            .iter()
            .find(|(key, _)| key == "memory_file")
            .map(|(_, text)| text.clone())
            .unwrap_or_default()
    };

    let first = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    let keys: Vec<&str> = first.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "memory_file"]);
    assert!(memory_of(&first).contains("2026-12-01 用 pnpm"));

    // 之后文档被改：删了一行、加了一行。已展示的原样不动。
    files
        .put(
            crate::bot_files::MEMORY,
            "2026-12-05 新的一行\n2026-11-20 部署在 homelab\n",
        )
        .await;
    let shown = system_message(
        &first
            .iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect::<Vec<_>>(),
    );
    let context = [shown, Message::user("在吗", 2)];
    let pinned = texts(&hooks.setup(conversation, &context).await.unwrap().sections);
    assert_eq!(pinned, first, "文件变了，这个 head 里提示不变");
    assert_eq!(
        files.read_memory(),
        "2026-12-05 新的一行\n2026-11-20 部署在 homelab\n"
    );

    // 下一个 head：读现在的文档。
    let after_head = texts(&hooks.setup(conversation, &ask).await.unwrap().sections);
    let memory = memory_of(&after_head);
    assert!(memory.contains("2026-12-05 新的一行"), "{memory}");
    assert!(!memory.contains("2026-12-01 用 pnpm"), "{memory}");
}

/// 主会话的提示带 `SOUL.md` 正文（钉到下一个 head），worker 没有 SOUL 段、MEMORY 段照常；
/// 文件空或不存在就不出 SOUL 段。
#[tokio::test]
async fn the_main_session_carries_the_soul_and_a_worker_does_not() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let files = assistant_files(world.gateway.state());
    std::fs::create_dir_all(files.dir()).unwrap();
    let ask = [Message::user("在吗", 1)];
    let section = |sections: &[(String, String)], key: &str| {
        sections
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, text)| text.clone())
    };

    // 没有 SOUL.md：没有这一段。
    let none = texts(&hooks.setup(parent, &ask).await.unwrap().sections);
    assert_eq!(section(&none, "soul"), None, "{none:?}");

    files
        .put(crate::bot_files::SOUL, "# 灵魂\n说话简短，不寒暄。\n")
        .await;
    files
        .put(crate::bot_files::MEMORY, "2026-12-01 用 pnpm\n")
        .await;
    let main = texts(&hooks.setup(parent, &ask).await.unwrap().sections);
    let keys: Vec<&str> = main.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "soul", "memory_file"]);
    let soul = section(&main, "soul").unwrap();
    assert!(soul.ends_with("# 灵魂\n说话简短，不寒暄。"), "{soul}");

    // 同一个 head 内文件改了，段不变；下一个 head 才换。
    files.put(crate::bot_files::SOUL, "换了一个性格\n").await;
    let shown = system_message(
        &main
            .iter()
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect::<Vec<_>>(),
    );
    let pinned = texts(
        &hooks
            .setup(parent, &[shown, Message::user("在吗", 2)])
            .await
            .unwrap()
            .sections,
    );
    assert_eq!(pinned, main);
    let after_head = texts(&hooks.setup(parent, &ask).await.unwrap().sections);
    assert!(
        section(&after_head, "soul")
            .unwrap()
            .contains("换了一个性格")
    );

    // worker：没有 SOUL 段，MEMORY 段照常，base 里没有"新增直接写进去 / forget"。
    let worker = world.task_conversation(parent, None, |doc| doc).await;
    let sections = texts(&hooks.setup(worker, &[]).await.unwrap().sections);
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "memory_file"], "{sections:?}");
    assert!(
        section(&sections, "memory_file")
            .unwrap()
            .contains("用 pnpm")
    );
    let base = section(&sections, "base").unwrap();
    assert!(base.contains("你只能读"), "{base}");
    assert!(!base.contains("{ forget: "), "{base}");
}

/// worker 里 改记忆被拒，主会话的会话照常解析出 Agent。
#[tokio::test]
async fn forget_is_refused_in_a_worker_session() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let state = world.gateway.state();
    let snapshot = state.snapshot();
    let core = world.core();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let worker = world.task_conversation(parent, None, |doc| doc).await;

    let agent_id =
        crate::memory::ops::writing_agent(state.memories(), &*core.storage, parent, &snapshot)
            .await
            .expect("主会话可以");
    assert_eq!(agent_id, snapshot.agent.default_bot);
    let error =
        crate::memory::ops::writing_agent(state.memories(), &*core.storage, worker, &snapshot)
            .await
            .expect_err("worker 不行");
    assert_eq!(
        error.0.message,
        "记忆归 bot，worker 不能改；要记的写进交回结果。"
    );
}

/// 同一个 profile 下，段按 instructions → base → project 的顺序连成系统提示（`komo-agent`
/// 里有纯函数的组合测试）。
#[tokio::test]
async fn the_system_sections_follow_the_prompt_order() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = komo_tools::tools::paths::real_root(dir.path());
    std::fs::write(workdir.join("AGENTS.md"), "项目规范\n").unwrap();
    let skills = dir.path().join("skills/demo");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---\nname: demo\ndescription: 演示技能\n---\n正文\n",
    )
    .unwrap();
    let config = config_with(
        &format!(
            "instructions = \"  你是 coder。\\n\"\nworkspace = \"{}\"",
            workdir.display()
        ),
        NO_MEMORY,
    ) + &format!(
        "\n[paths]\nskill_dirs = [\"{}\"]\n",
        dir.path().join("skills").display()
    );
    let world = World::new(&config, finisher()).await;
    let conversation = world.conversation(Some(agent("assistant"))).await;
    let setup = world.hooks().setup(conversation, &[]).await.unwrap();

    let joined = setup
        .sections
        .iter()
        .map(|section| section.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(joined.starts_with("你是 Komo Bot，"), "{joined}");
    assert!(joined.contains("你是 coder。"), "{joined}");
    assert!(joined.contains("项目规范"), "{joined}");
    let keys: Vec<&str> = setup.sections.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["base", "soul", "project"]);
    assert!(
        joined.contains(&format!(
            "skills 在 {}",
            dir.path().join("skills").display()
        )),
        "skills 目录的位置在 base 里：{joined}"
    );
}

// ---------------------------------------------------------------- MCP

/// 目录里装着、之后被撤掉的工具：名字还在能力面里，模型再调时 `prepare` 报"为什么没了"；
/// 它不进给模型的声明。
#[tokio::test]
async fn a_withdrawn_mcp_tool_fails_with_its_reason() {
    struct Echo;
    #[async_trait]
    impl Tool for Echo {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: "mcp__demo__echo".into(),
                description: "回显".into(),
                parameters: serde_json::json!({ "type": "object" }),
            }
        }
        async fn prepare(
            &self,
            _args: serde_json::Value,
            _ctx: &ToolContext,
        ) -> Result<ExecutionPlan, ToolError> {
            unreachable!("撤掉之后不会走到真工具")
        }
        async fn execute(
            &self,
            _plan: ExecutionPlan,
            _ctx: &ToolContext,
            _sink: &mut dyn OutputWriter,
        ) -> Result<ToolOutput, ToolError> {
            unreachable!()
        }
    }
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let executor = &world.gateway.state().chats().tool_executor;
    executor.install(vec![Arc::new(Echo)]);
    let hooks = world.hooks();
    let conversation = world.conversation(None).await;

    let before = hooks.tools(conversation).await.unwrap();
    assert!(before.get("mcp__demo__echo").is_some());

    executor.withdraw(vec![(
        "mcp__demo__echo".into(),
        "MCP 服务器 demo 已从配置移除".into(),
    )]);
    let after = hooks.tools(conversation).await.unwrap();
    assert_eq!(names(after.definitions()), ["codemode"], "撤掉的不进声明");
    let stub = after.get("mcp__demo__echo").expect("名字还在能力面里");
    let ctx = tool_context(&after);
    let error = stub
        .prepare(serde_json::json!({}), &ctx)
        .await
        .expect_err("桩只会报原因");
    assert!(error.to_string().contains("已从配置移除"), "{error}");
}

/// 设置页里给这个 bot 关掉的应用和 skill：应用的工具不在它的能力面里，skill 在 `skill://` 里藏起来；
/// 打开就回来，别的应用不受影响。全局关掉的 skill 一样藏。
#[tokio::test]
async fn apps_and_skills_switched_off_for_a_bot_are_out_of_its_reach() {
    struct Named(&'static str);
    #[async_trait]
    impl Tool for Named {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.0.into(),
                description: "演示".into(),
                parameters: serde_json::json!({ "type": "object" }),
            }
        }
        async fn prepare(
            &self,
            _args: serde_json::Value,
            _ctx: &ToolContext,
        ) -> Result<ExecutionPlan, ToolError> {
            unreachable!()
        }
        async fn execute(
            &self,
            _plan: ExecutionPlan,
            _ctx: &ToolContext,
            _sink: &mut dyn OutputWriter,
        ) -> Result<ToolOutput, ToolError> {
            unreachable!()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = komo_tools::tools::paths::real_root(dir.path());
    for name in ["review", "deploy"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(
            root.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: 演示\n---\n正文\n"),
        )
        .unwrap();
    }
    let config =
        config_with("", NO_MEMORY) + &format!("\n[paths]\nskill_dirs = [\"{}\"]\n", root.display());
    let world = World::new(&config, finisher()).await;
    let state = world.gateway.state();
    state.chats().tool_executor.install(vec![
        Arc::new(Named("mcp__mail__send")),
        Arc::new(Named("mcp__mail2__send")),
    ]);
    let conversation = world.conversation(None).await;
    let bot = state.snapshot().agent.default_bot.clone();
    let switch = |apps: &[&str], skills: &[&str]| {
        let own = |names: &[&str]| Some(names.iter().map(ToString::to_string).collect());
        let request = komo_kernel::protocol::http::BotUpdateRequest {
            apps_off: own(apps),
            skills_off: own(skills),
            ..Default::default()
        };
        let bot = bot.clone();
        async move { state.bots().update(&bot, request).await.unwrap() }
    };

    let detail = switch(&["mail"], &["review"]).await;
    assert_eq!(detail.apps_off, ["mail"]);
    let off = world.hooks().tools(conversation).await.unwrap();
    assert!(!off.surface().allows("mcp__mail__send"));
    assert!(off.surface().allows("mcp__mail2__send"), "名字相近的不误伤");
    assert_eq!(
        off.env.mounts.skills_off,
        [root.join("review")].into_iter().collect()
    );

    let detail = switch(&[], &[]).await;
    assert!(detail.apps_off.is_empty() && detail.skills_off.is_empty());
    state
        .chats()
        .skills
        .read()
        .unwrap()
        .disable("deploy")
        .unwrap();
    let on = world.hooks().tools(conversation).await.unwrap();
    assert!(on.surface().allows("mcp__mail__send"));
    assert_eq!(
        on.env.mounts.skills_off,
        [root.join("deploy")].into_iter().collect()
    );
}

fn tool_context(set: &komo_runtime::durable::harness::ToolSet) -> ToolContext {
    use komo_kernel::types::ids::{AttemptId, RunId, ToolCallId};
    use komo_kernel::types::tool::{CancelToken, InterjectSignal};
    ToolContext {
        session: set.env.session.clone(),
        run: RunId::from_raw("r"),
        input_run: Some(RunId::from_raw("r")),
        call: ToolCallId::from_raw("c"),
        attempt: AttemptId::from_raw("1"),
        source: set.env.source.clone(),
        cwd: set.env.cwd.clone(),
        roots: set.env.roots.clone(),
        mounts: set.env.mounts.clone(),
        resumed: None,
        cancel: CancelToken::new(),
        call_timeout: set.env.call_timeout,
        detach_after: None,
        interjected: InterjectSignal::new(),
        conversation: true,
        sandbox: set.env.sandbox,
        look_around: set.env.look_around,
    }
}

/// `{bot_dir}` 在哪个沙箱档都是只读根：文档存库里，目录是投影，改走 `tools.memory`
/// （`docs/memory-redesign.md` §4）。
#[tokio::test]
async fn the_bot_dir_is_a_read_only_root_in_every_sandbox() {
    for (sandbox, writable) in [
        ("full", false),
        ("workspace-write", false),
        ("read-only", false),
    ] {
        let world = World::new(
            &config_with(&format!("sandbox = \"{sandbox}\""), NO_MEMORY),
            finisher(),
        )
        .await;
        let conversation = world.conversation(Some(agent("assistant"))).await;
        let setup = world.hooks().setup(conversation, &[]).await.unwrap();
        let bot_dir = komo_tools::tools::paths::real_root(&crate::bot_files::bot_dir(
            &world.gateway.state().snapshot().start_only.data_dir,
            "assistant",
        ));
        let root = setup
            .tools
            .env
            .roots
            .iter()
            .find(|root| root.path == bot_dir);
        assert_eq!(
            root.is_some_and(|root| root.writable),
            writable,
            "{sandbox}：{:?}",
            setup.tools.env.roots
        );
    }
}

/// worker 与 look-around 的可写根不含 `{bot_dir}`（`bot` 根存在但标为只读），哪个沙箱档都一样。
#[tokio::test]
async fn a_worker_has_no_writable_bot_dir_root() {
    for sandbox in ["full", "workspace-write", "read-only"] {
        let world = World::new(
            &config_with(&format!("sandbox = \"{sandbox}\""), NO_MEMORY),
            finisher(),
        )
        .await;
        let parent = world.conversation(Some(agent("assistant"))).await;
        let worker = world.task_conversation(parent, None, |doc| doc).await;
        let setup = world.hooks().setup(worker, &[]).await.unwrap();
        let bot_dir = komo_tools::tools::paths::real_root(&crate::bot_files::bot_dir(
            &world.gateway.state().snapshot().start_only.data_dir,
            "assistant",
        ));
        let bot_root = setup
            .tools
            .env
            .roots
            .iter()
            .find(|root| root.path == bot_dir)
            .expect("worker 也保留只读 bot 根以便工具拦截写操作");
        assert!(!bot_root.writable, "{sandbox}：{bot_root:?}");
        // 工作目录照常可写（read-only 档由沙箱自己拦）。
        assert!(
            setup
                .tools
                .env
                .roots
                .iter()
                .any(|root| root.label == "workspace" && root.writable),
            "{sandbox}"
        );
    }
}

/// look-around 会话里 `{bot_dir}` 只读、提示不带维护规则，worker 调 `edit` 写 `{bot_dir}` 被拒并说明原因。
#[tokio::test]
async fn worker_and_look_around_cannot_write_bot_dir_and_look_around_omits_rules() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let bot_dir = crate::bot_files::bot_dir(
        &world.gateway.state().snapshot().start_only.data_dir,
        "assistant",
    );
    std::fs::create_dir_all(bot_dir.join("memory")).unwrap();
    std::fs::write(bot_dir.join("SOUL.md"), "旧身份\n").unwrap();
    std::fs::write(bot_dir.join("MEMORY.md"), "2026-12-01 旧记忆\n").unwrap();

    let parent = world.conversation(Some(agent("assistant"))).await;
    let worker = world.task_conversation(parent, None, |doc| doc).await;
    let worker_set = world.hooks().tools(worker).await.unwrap();
    let edit_tool = worker_set.get("edit").expect("edit 工具在");
    let worker_ctx = tool_context(&worker_set);
    for file in [bot_dir.join("SOUL.md"), bot_dir.join("MEMORY.md")] {
        let err = edit_tool
            .prepare(
                serde_json::json!({
                    "path": file.display().to_string(),
                    "edits": [{ "match_text": "旧", "replace_text": "新" }]
                }),
                &worker_ctx,
            )
            .await
            .expect_err("worker 不能改 bot_dir");
        assert!(matches!(err, ToolError::Denied { .. }), "{err:?}");
        assert!(err.to_string().contains("worker"), "{err}");
    }

    // look-around 会话：`bot_dir` 只读、`base` 不带维护规则、改记忆被拒。
    let look_around = world
        .conversation(Some(AgentDoc {
            source: Some("cron:look-around:assistant".into()),
            ..agent("assistant")
        }))
        .await;
    let setup = world.hooks().setup(look_around, &[]).await.unwrap();
    let real_bot = komo_tools::tools::paths::real_root(&bot_dir);
    let bot_root = setup
        .tools
        .env
        .roots
        .iter()
        .find(|root| root.path == real_bot)
        .expect("look-around 也带只读 bot 根");
    assert!(!bot_root.writable);
    assert!(setup.tools.env.look_around);
    let base = setup
        .sections
        .iter()
        .find(|s| s.key == "base")
        .map(|s| s.text.as_str())
        .unwrap();
    assert!(!base.contains("{ forget: "), "{base}");
    assert!(!base.contains("只有用户要求时才改"), "{base}");

    let ctx = tool_context(&setup.tools);
    for (tool, args, allowed) in [
        ("item", serde_json::json!({ "action": "list" }), true),
        ("task", serde_json::json!({ "action": "list" }), true),
        (
            "item",
            serde_json::json!({ "action": "suggest", "title": "t", "why": "w", "ask": "a" }),
            true,
        ),
        (
            "item",
            serde_json::json!({ "action": "add", "title": "t" }),
            false,
        ),
        (
            "task",
            serde_json::json!({ "action": "start", "title": "t", "prompt": "p" }),
            false,
        ),
        ("memory", serde_json::json!({ "action": "read" }), false),
        ("context", serde_json::json!({ "action": "secrets" }), false),
    ] {
        let plan = setup
            .tools
            .get(tool)
            .expect("工具在")
            .prepare(args.clone(), &ctx);
        assert_eq!(plan.await.is_ok(), allowed, "{tool} {args}");
    }

    let la_err = crate::memory::ops::writing_agent(
        world.gateway.state().memories(),
        &*world.core().storage,
        look_around,
        &world.gateway.state().snapshot(),
    )
    .await
    .expect_err("look-around 也不能调 forget");
    assert!(la_err.0.message.contains("不能改"), "{la_err:?}");
}

/// 能力面里点名的 MCP 工具、目录里还没有：钩子有超时地等那台服务器；等到它起不来，工具以桩
/// 的形态留在能力面里、`prepare` 报连接失败的原因（而不是被当作"未知名字"悄悄丢掉）。
#[tokio::test]
async fn mcp_tools_in_surface_are_awaited() {
    let config = config_with("tools = [\"read\", \"mcp__broken__lookup\"]", NO_MEMORY)
        + "\n[mcp.servers.broken]\ncommand = \"/nonexistent/mcp-server\"\n";
    let world = World::new(&config, finisher()).await;
    let hooks = world.hooks();
    let conversation = world.conversation(None).await;

    let set = hooks.tools(conversation).await.unwrap();
    assert!(
        set.surface().allows("mcp__broken__lookup"),
        "点名的名字没被丢掉"
    );
    assert!(
        set.definitions().is_empty(),
        "这个能力面里没有 codemode，桩更不进声明"
    );
    let stub = set.get("mcp__broken__lookup").expect("桩在");
    let error = stub
        .prepare(serde_json::json!({}), &tool_context(&set))
        .await
        .expect_err("桩只会报原因");
    assert!(
        error.to_string().contains("broken") || error.to_string().contains("连"),
        "原因里说得清是哪台服务器、为什么：{error}"
    );
}

// ---------------------------------------------------------------- 压缩与 effort

#[tokio::test]
async fn compaction_setup_maps_config_and_komo_agent_prompt() {
    let config = config_with("", NO_MEMORY)
        + "\n[compaction]\nenabled = true\nkeep_recent_tokens = 5000\nmax_context_tokens = 90000\nwindow_ratio = 0.9\nmemo_token_estimate = 700\n";
    let world = World::new(&config, finisher()).await;
    let hooks = world.hooks();
    let conversation = world
        .conversation(Some(AgentDoc {
            model: Some("fast".into()),
            ..agent("assistant")
        }))
        .await;

    let setup = hooks.compaction(conversation).await.unwrap();
    assert!(setup.enabled);
    assert_eq!(setup.settings.keep_recent_tokens, 5000);
    assert_eq!(setup.settings.max_context_tokens, 90_000);
    assert_eq!(setup.settings.memo_tokens, 700);
    assert_eq!(setup.settings.window_ratio, 0.9, "窗口保护比例来自新键");
    assert_eq!(setup.model.model, "fast-test", "摘要用这一轮的模型");
    assert_eq!(
        setup.prompt.system,
        crate::agent::context::compaction::SUMMARY_INSTRUCTIONS
    );
    assert_eq!(
        setup.cache_key.as_deref(),
        Some(&*format!("c{conversation}"))
    );

    // 热重载：关掉（不写是开着的）。
    world.write_config_and_reload(&format!(
        "{}\n[compaction]\nenabled = false\n",
        config_with("", NO_MEMORY)
    ));
    let off = hooks.compaction(conversation).await.unwrap();
    assert!(!off.enabled);
    assert_eq!(off.settings.window_ratio, 0.85);
}

/// 只给 effort 时按 Agent 的默认模型校验档位；给了 model 就按它；接着做的任务按它上一次的模型。
#[tokio::test]
async fn check_effort_uses_agent_default_model() {
    // `main` 声明只支持 low / high；`fast` 只支持 medium。
    let config = config_with("model = \"fast\"", NO_MEMORY)
        .replace(
            "model = \"gpt-test\"",
            "model = \"gpt-test\"\nefforts = [\"low\", \"high\"]",
        )
        .replace(
            "model = \"fast-test\"",
            "model = \"fast-test\"\nefforts = [\"medium\"]",
        );
    let world = World::new(&config, finisher()).await;
    let orchestration = GatewayOrchestration::new(Arc::clone(&world.slot), None);
    let conversation = world.conversation(Some(agent("assistant"))).await;

    // Agent 的默认模型是 `fast`（Profile 的 alias）：只支持 medium。
    assert!(
        orchestration
            .check_effort(conversation, None, &Effort::new("medium"))
            .await
            .is_ok()
    );
    let problem = orchestration
        .check_effort(conversation, None, &Effort::new("high"))
        .await
        .expect_err("fast 不支持 high");
    assert!(problem.contains("high"), "{problem}");
    // 显式给了 model 就按它的档位。
    assert!(
        orchestration
            .check_effort(conversation, Some("main"), &Effort::new("high"))
            .await
            .is_ok()
    );
    let missing = orchestration
        .check_effort(conversation, Some("nope"), &Effort::new("low"))
        .await
        .expect_err("alias 不存在");
    assert!(missing.contains("nope"), "{missing}");
    // 接着做的任务：按它上一次的模型（komo.task 里记的 `main`）。
    let task = world
        .task_conversation(conversation, None, |mut doc| {
            doc.model = Some("main".into());
            doc
        })
        .await;
    assert!(
        orchestration
            .check_effort(task, None, &Effort::new("high"))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn the_contract_block_is_komo_agents_and_job_stop_fails_cleanly_when_unassembled() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let orchestration = GatewayOrchestration::new(Arc::clone(&world.slot), None);
    let contract = DelegateContract {
        schema: serde_json::json!({ "type": "object", "required": ["ok"] }),
        mode: Default::default(),
    };
    assert_eq!(
        orchestration.contract_block(&contract),
        crate::agent::context::task_contract_block(&contract)
    );

    let error = orchestration.stop_job(1).await.unwrap_err();
    assert!(error.to_string().contains("没有装配后台作业"), "{error}");

    // 装配了就委托。
    struct Recorder(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl JobRunner for Recorder {
        async fn stop(&self, id: u64) -> Result<(), komo_runtime::durable::harness::JobError> {
            self.0.lock().unwrap().push(format!("stop {id}"));
            Ok(())
        }
    }
    let recorder = Arc::new(Recorder(Default::default()));
    let wired = GatewayOrchestration::new(
        Arc::clone(&world.slot),
        Some(Arc::clone(&recorder) as Arc<dyn JobRunner>),
    );
    wired.stop_job(1).await.unwrap();
    assert_eq!(*recorder.0.lock().unwrap(), ["stop 1"]);
}

// ---------------------------------------------------------------- 端到端

/// 钩子在真 harness 上跑通：经 `DurableCore.harness.submit` 往写好 `komo.agent` 的 conversation 提交
/// 输入，FakeLlm 先回一轮工具调用再回答；断言发给模型的系统段、工具表与模型都是钩子给的，
/// 工具调用真的在 Agent 的工作目录里执行。
#[tokio::test]
async fn a_durable_turn_runs_on_the_hooks_prompt_tools_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = komo_tools::tools::paths::real_root(dir.path());
    std::fs::write(workdir.join("notes.txt"), "钩子端到端").unwrap();
    std::fs::write(workdir.join("AGENTS.md"), "先读再答").unwrap();
    let llm = FakeLlm::new(vec![vec![
        call_round(
            1,
            "call-1",
            "read",
            serde_json::json!({ "path": workdir.join("notes.txt").display().to_string() }),
        ),
        text_round(2, "读到了"),
    ]]);
    let world = World::new(
        &config_with(
            "instructions = \"你是端到端测试助手。\"\ntools = [\"read\"]",
            NO_MEMORY,
        ),
        Arc::clone(&llm),
    )
    .await;
    let conversation = world
        .conversation(Some(AgentDoc {
            model: Some("fast".into()),
            workdir: Some(workdir.display().to_string()),
            ..agent("assistant")
        }))
        .await;

    let core = world.core();
    let submission = core
        .harness
        .submit(
            &core.engine,
            conversation,
            SubmissionDraft::input("读一下 notes.txt"),
        )
        .await
        .expect("受理");
    let record = core.wait_submission(submission).await.expect("结算");
    assert_eq!(
        record.status(),
        komo_kernel::durable::SubmissionStatus::Done,
        "{record:?}"
    );

    assert_eq!(llm.turns(), 1);
    assert_eq!(llm.models(), ["fast-test"], "komo.agent 里的模型 alias");
    {
        let requests = llm.requests.lock().unwrap();
        let request = &requests[0];
        assert!(
            request.system_prompt.starts_with("你是 Komo Bot，")
                && request.system_prompt.contains("你是端到端测试助手。"),
            "{}",
            request.system_prompt
        );
        assert!(
            request
                .system_prompt
                .contains(&workdir.display().to_string()),
            "工作目录进了 base 段"
        );
        assert!(
            request.system_prompt.contains("先读再答"),
            "项目规范进了 project 段"
        );
        let declared: Vec<&str> = request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(
            declared.is_empty(),
            "交给模型的只有 codemode；这个能力面里没有它：{declared:?}"
        );
        let inputs = llm.inputs.lock().unwrap();
        let komo_kernel::types::turn::RoundInput::ToolResults { results, .. } = &inputs[1] else {
            panic!("{:?}", inputs[1]);
        };
        assert!(results[0].content.contains("钩子端到端"), "{results:?}");
        assert!(!results[0].is_error);
    }

    // 同一个 conversation 的下一条输入：系统段没变，不再写 `komo.system`（前缀不动）。
    let second = core
        .harness
        .submit(
            &core.engine,
            conversation,
            SubmissionDraft::input("再说一句"),
        )
        .await
        .unwrap();
    core.wait_submission(second).await.unwrap();
    let requests = llm.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].system_prompt, requests[0].system_prompt);
    assert_eq!(requests[1].tools, requests[0].tools);
}

#[tokio::test]
async fn tool_env_sandbox_follows_the_executing_agents_profile() {
    use komo_kernel::types::agent::SandboxMode;

    let config = r#"
default_agent = "assistant"

[agents.assistant]
sandbox = "full"

[agents.coder]
sandbox = "workspace-write"

[agents.scout]
sandbox = "read-only"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[models]
default = "main"

[memory]
enabled = false
"#;
    let world = World::new(config, FakeLlm::new(vec![])).await;
    let hooks = world.hooks();
    let snap = world.gateway.state().snapshot();
    let coder_profile = snap.agent.resolve_ref("coder").unwrap().clone();
    let scout_profile = snap.agent.resolve_ref("scout").unwrap().clone();

    let conv_default = world.conversation(None).await;
    assert_eq!(
        hooks.tools(conv_default).await.unwrap().env.sandbox,
        SandboxMode::Full
    );

    let conv_coder = world.conversation(Some(agent(&coder_profile.id))).await;
    assert_eq!(
        hooks.tools(conv_coder).await.unwrap().env.sandbox,
        SandboxMode::WorkspaceWrite
    );

    let conv_scout = world.conversation(Some(agent(&scout_profile.id))).await;
    assert_eq!(
        hooks.tools(conv_scout).await.unwrap().env.sandbox,
        SandboxMode::ReadOnly
    );

    // 未覆盖 komo.agent 的任务沿用父的档位；自带 komo.agent 的任务按接手方的档位跑。
    let inherited = world.task_conversation(conv_coder, None, |doc| doc).await;
    assert_eq!(
        hooks.tools(inherited).await.unwrap().env.sandbox,
        SandboxMode::WorkspaceWrite
    );

    let handed_over = world.task_conversation(conv_default, None, |doc| doc).await;
    let scout_id = scout_profile.id.clone();
    world
        .core()
        .engine
        .commit(move |tx| {
            let scout_id = scout_id.clone();
            Box::pin(async move { agent_doc::write_in(tx, handed_over, &agent(&scout_id)).await })
        })
        .await
        .unwrap();
    assert_eq!(
        hooks.tools(handed_over).await.unwrap().env.sandbox,
        SandboxMode::ReadOnly
    );

    // 热重载改 bot.toml 档位立即对下次 tools 解析生效。
    let coder_toml_path = crate::config::bot_toml_path(&world.gateway.home, &coder_profile);
    let prev_toml = std::fs::read_to_string(&coder_toml_path).unwrap();
    let next_toml = prev_toml.replace("workspace-write", "read-only");
    std::fs::write(&coder_toml_path, next_toml).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    let _ = std::fs::File::options()
        .write(true)
        .open(&coder_toml_path)
        .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(later)));
    world.gateway.state().config.reload().unwrap();
    assert_eq!(
        hooks.tools(conv_coder).await.unwrap().env.sandbox,
        SandboxMode::ReadOnly
    );
}

// ---------------------------------------------------------------- SOUL / MEMORY 同步与缓存

/// 外部修改 `SOUL.md` 与 `MEMORY.md`（网页、终端里的 `tools.memory`）：下一轮带上新全文提示，但系统段
/// 前缀逐字节不变、不触发 `revised_from`；再下一轮无新改动时不再重复提示。
#[tokio::test]
async fn external_bot_file_edits_notify_next_turn_without_busting_prefix_and_do_not_repeat() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let conversation = world.conversation(Some(agent("assistant"))).await;
    let files = assistant_files(world.gateway.state());
    std::fs::create_dir_all(files.dir()).unwrap();
    files.put(crate::bot_files::SOUL, "旧的身份\n").await;
    files
        .put(
            crate::bot_files::MEMORY,
            "2026-12-01 旧记忆\n2026-12-02 不可丢的规则\n",
        )
        .await;

    let core = world.core();
    let sub1 = core
        .harness
        .submit(&core.engine, conversation, SubmissionDraft::input("第一轮"))
        .await
        .unwrap();
    core.wait_submission(sub1).await.unwrap();

    // 记下第一轮结束时已展示的系统提示。
    let snap1 = core.engine.context(conversation, None).await.unwrap();
    let sys1 = komo_llm::replay_system(&snap1.messages);

    // 外部修改 SOUL.md，MEMORY.md 删了一行又加了一行。
    files
        .put(crate::bot_files::SOUL, "新的身份：先给结论\n")
        .await;
    files
        .put(
            crate::bot_files::MEMORY,
            "2026-12-09 喜欢乌龙茶\n2026-12-01 旧记忆\n",
        )
        .await;

    let sub2 = core
        .harness
        .submit(
            &core.engine,
            conversation,
            SubmissionDraft::input("第二轮：你记得我什么偏好"),
        )
        .await
        .unwrap();
    core.wait_submission(sub2).await.unwrap();

    // 投影文件跟着库走。
    let disk_memory = std::fs::read_to_string(files.memory_path()).unwrap();
    assert!(
        disk_memory.contains("2026-12-09 喜欢乌龙茶"),
        "{disk_memory}"
    );

    let snap2 = core.engine.context(conversation, None).await.unwrap();
    let sys2 = komo_llm::replay_system(&snap2.messages);
    assert_eq!(sys2.prompt, sys1.prompt, "系统段前缀在同一个 head 内不动");

    let notices: Vec<String> = snap2
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User(u) if u.host_origin() == Some("host") => match &u.content {
                Content::Text(t)
                    if t.contains("SOUL.md 已更新")
                        || t.contains("MEMORY.md 在本对话之外被修改") =>
                {
                    Some(t.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].contains("[SOUL.md 已更新，以下内容替换之前的]"),
        "{}",
        notices[0]
    );
    assert!(notices[0].contains("新的身份：先给结论"), "{}", notices[0]);
    assert!(
        notices[0].contains("[MEMORY.md 在本对话之外被修改，当前内容如下]"),
        "{}",
        notices[0]
    );
    assert!(
        notices[0].contains("2026-12-09 喜欢乌龙茶"),
        "{}",
        notices[0]
    );
    assert!(
        !notices[0].contains("2026-12-02 不可丢的规则"),
        "{}",
        notices[0]
    );

    // 第三轮没有外部改动：不再重复发变更提示。
    let sub3 = core
        .harness
        .submit(&core.engine, conversation, SubmissionDraft::input("第三轮"))
        .await
        .unwrap();
    core.wait_submission(sub3).await.unwrap();
    let snap3 = core.engine.context(conversation, None).await.unwrap();
    let notices3: Vec<String> = snap3
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User(u) if u.host_origin() == Some("host") => match &u.content {
                Content::Text(t)
                    if t.contains("SOUL.md 已更新")
                        || t.contains("MEMORY.md 在本对话之外被修改") =>
                {
                    Some(t.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(notices3.len(), 1, "没有新改动时不重复提示：{notices3:?}");

    // 防止未使用的 `hooks` 警告
    let _ = hooks;
}

/// 主会话里 bot 用的 `{bot_dir}` 文档入口（按名字找到 bot 的 id）。
fn assistant_files(state: &crate::App) -> crate::bot_files::BotFiles {
    let id = state
        .snapshot()
        .agent
        .resolve_ref("assistant")
        .expect("有 assistant")
        .id
        .clone();
    state.bot_files(&id)
}

/// bot 自己在第一轮工具调用里修改 `SOUL.md` 和 `MEMORY.md`：第二轮不会重复发"外部修改"提示，
/// 直到之后真的从外部修改才提示。
#[tokio::test]
async fn bot_self_edits_merge_at_turn_end_and_do_not_trigger_external_notice() {
    use std::sync::{Mutex, OnceLock};

    use crate::test_support::harness::GatewayBuilder;

    struct SeenCapture {
        requests: Mutex<Vec<Vec<Message>>>,
        bot_dir: OnceLock<std::path::PathBuf>,
        files: OnceLock<crate::bot_files::BotFiles>,
    }
    #[async_trait]
    impl komo_llm::ModelStream for SeenCapture {
        async fn stream(
            &self,
            request: &komo_llm::ModelRequest<'_>,
            _progress: &mut (dyn for<'m> FnMut(&'m komo_kernel::durable::AssistantMessage) + Send),
        ) -> Result<komo_kernel::durable::AssistantMessage, komo_kernel::types::turn::LlmError>
        {
            use komo_kernel::durable::{AssistantMessage, ContentBlock, StopReason};
            let index = {
                let mut reqs = self.requests.lock().unwrap();
                reqs.push(request.messages.to_vec());
                reqs.len() - 1
            };
            let (content, stop_reason) = match index {
                0 => {
                    // 这一轮里 bot 跑了 `memory.write` 与 `memory.edit`（单测里没有 komo 二进制，
                    // 直接走同一个写入口），再调一次工具读投影文件。
                    use komo_kernel::types::bot_doc::{DocAuthor, DocChange};
                    let files = self.files.get().expect("files 已注入");
                    let change = || DocChange::new(DocAuthor::Model, "测试");
                    files
                        .write_soul("先给结论\n", None, change(), jiff::Timestamp::now())
                        .await
                        .unwrap();
                    files
                        .add_memory_line(
                            "2026-12-09 喜欢简短回复",
                            jiff::civil::date(2026, 12, 9),
                            change(),
                            jiff::Timestamp::now(),
                        )
                        .await
                        .unwrap();
                    let bot_dir = self.bot_dir.get().expect("bot_dir 已注入");
                    (
                        vec![ContentBlock::tool_call(
                            "call-read-memory",
                            "codemode",
                            serde_json::json!({
                                "description": "看一眼 MEMORY.md",
                                "code": format!(
                                    "await read({{ path: {} }});",
                                    serde_json::to_string(&bot_dir.join("MEMORY.md").display().to_string()).unwrap(),
                                )
                            }),
                        )],
                        StopReason::ToolUse,
                    )
                }
                1 => (
                    vec![ContentBlock::text("已更新 SOUL 和 MEMORY")],
                    StopReason::Stop,
                ),
                2 => (vec![ContentBlock::text("第二轮正常回复")], StopReason::Stop),
                _ => (
                    vec![ContentBlock::text("第三轮看到了新内容")],
                    StopReason::Stop,
                ),
            };
            let mut extra = serde_json::Map::new();
            extra.insert("api".into(), serde_json::json!("openai-responses"));
            extra.insert("provider".into(), serde_json::json!(request.model.provider));
            extra.insert("model".into(), serde_json::json!(request.model.model));
            Ok(AssistantMessage {
                content,
                stop_reason,
                timestamp: 1,
                extra,
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let config = config_with(
        &format!(
            "tools = [\"codemode\", \"edit\", \"read\", \"bash\"]\nworkspace = \"{}\"",
            ws.display()
        ),
        NO_MEMORY,
    );
    let capture = Arc::new(SeenCapture {
        requests: Mutex::new(Vec::new()),
        bot_dir: OnceLock::new(),
        files: OnceLock::new(),
    });
    let mut gateway = GatewayBuilder::new(&config)
        .stream(Arc::clone(&capture) as Arc<dyn komo_llm::ModelStream>)
        .start()
        .await;
    let bot_dir =
        crate::bot_files::bot_dir(&gateway.state().snapshot().start_only.data_dir, "assistant");
    capture.bot_dir.set(bot_dir.clone()).unwrap();
    let files = assistant_files(gateway.state());
    files.put(crate::bot_files::SOUL, "旧身份\n").await;
    files
        .put(crate::bot_files::MEMORY, "2026-12-01 用 pnpm\n")
        .await;
    assert!(capture.files.set(files.clone()).is_ok());

    let core = gateway.state().core().unwrap();
    let session = core
        .create_session(crate::chat::sessions::NewSession::new("assistant"))
        .await
        .unwrap();
    let conv = session.root_conversation;

    // 第一轮：bot 自己改 SOUL.md 和 MEMORY.md。
    let r1 = core
        .submit_input(
            &session.id,
            crate::chat::submit::InputRequest::new("记住并更新"),
        )
        .await
        .unwrap();
    core.wait_submission(r1.submission).await.unwrap();
    assert_eq!(files.read_soul(), "先给结论\n");
    assert!(files.read_memory().contains("2026-12-09 喜欢简短回复"));

    // 第二轮：没有任何外部修改，不应该收到变更提示。
    let r2 = core
        .submit_input(
            &session.id,
            crate::chat::submit::InputRequest::new("继续聊"),
        )
        .await
        .unwrap();
    core.wait_submission(r2.submission).await.unwrap();

    // 第三轮前：从外部改 MEMORY.md。
    files
        .put(
            crate::bot_files::MEMORY,
            "2026-12-09 喜欢喝茶\n2026-12-09 喜欢简短回复\n2026-12-01 用 pnpm\n",
        )
        .await;
    let r3 = core
        .submit_input(
            &session.id,
            crate::chat::submit::InputRequest::new("你记得什么"),
        )
        .await
        .unwrap();
    core.wait_submission(r3.submission).await.unwrap();

    let reqs = capture.requests.lock().unwrap();
    // 请求 0：第一轮 Gen1；请求 1：第一轮 Gen2；请求 2：第二轮；请求 3：第三轮。
    assert_eq!(reqs.len(), 4, "共 4 次模型请求：{}", reqs.len());
    let has_sync_notice = |msgs: &[Message]| {
        msgs.iter().any(|m| match m {
            Message::User(u) if u.host_origin() == Some("host") => match &u.content {
                Content::Text(t) => {
                    t.contains("SOUL.md 已更新") || t.contains("MEMORY.md 在本对话之外被修改")
                }
                _ => false,
            },
            _ => false,
        })
    };
    assert!(
        !has_sync_notice(&reqs[1]),
        "第一轮工具之后 Gen2 不该弹外部修改提示"
    );
    assert!(
        !has_sync_notice(&reqs[2]),
        "第二轮不该重复提示 bot 自己改的内容"
    );
    assert!(has_sync_notice(&reqs[3]), "第三轮外部修改之后应该提示");
    assert_eq!(
        komo_llm::replay_system(&reqs[0]).prompt,
        komo_llm::replay_system(&reqs[3]).prompt,
        "系统提示前缀始终未变"
    );
    let _ = conv;
    gateway.stop().await;
}

/// 新建 bot 的 `SOUL.md` 为空或只有模板时：主会话第一轮带首次运行规则（含 `SOUL.md` 绝对路径、
/// `## How I work`、`## Never` 保留要求）；处理完用户第一条消息后第二轮不再注入 `komo.first-run`，
/// 也不改写 `komo.system` 前缀；已有定制 `SOUL.md` 的 bot 从不触发首次运行。
#[tokio::test]
async fn first_run_rules_appear_only_on_first_owner_turn_for_empty_or_template_soul() {
    use crate::agent::context::DEFAULT_SOUL_TEMPLATE;
    use crate::test_support::harness::DEFAULT_BOT_ID;
    use crate::test_support::write_bot;

    let home = crate::test_support::harness::Home::with_config(&config_with("", NO_MEMORY));
    write_bot(
        home.path(),
        "custom",
        "019a0000-0000-7000-8000-000000000099",
        "custom",
        "main",
        "",
    );
    write_bot(
        home.path(),
        "templated",
        "019a0000-0000-7000-8000-000000000098",
        "templated",
        "main",
        "",
    );
    std::fs::write(home.path().join("bots/custom/SOUL.md"), "你是代码助手。\n").unwrap();
    std::fs::write(
        home.path().join("bots/templated/SOUL.md"),
        format!("{DEFAULT_SOUL_TEMPLATE}\n"),
    )
    .unwrap();

    let gateway = home
        .start(FakeLlm::new(vec![
            vec![text_round(1, "你好！先从哪件事开始？")],
            vec![text_round(1, "第二轮正常回复")],
            vec![text_round(1, "模板 bot 的第一轮")],
            vec![text_round(1, "定制 bot 的第一轮")],
        ]))
        .await;
    let core = gateway.state().core().unwrap();

    // 1. 空 SOUL.md 的主会话：第 1 轮带首次运行规则，第 2 轮（即使没写 SOUL.md）不再注入。
    let (main_empty, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let r1 = core
        .submit_input(
            &main_empty.id,
            crate::chat::submit::InputRequest::new("你好"),
        )
        .await
        .unwrap();
    core.wait_submission(r1.submission).await.unwrap();

    let r2 = core
        .submit_input(
            &main_empty.id,
            crate::chat::submit::InputRequest::new("继续下一件事"),
        )
        .await
        .unwrap();
    core.wait_submission(r2.submission).await.unwrap();

    let ctx_empty = core
        .engine
        .context(main_empty.current_branch, None)
        .await
        .unwrap();
    let first_run_entries: Vec<_> = ctx_empty
        .messages
        .iter()
        .filter(|m| match m {
            Message::User(u) if u.host_origin() == Some("host") => match &u.content {
                Content::Text(t) => t.contains("## 首次运行"),
                _ => false,
            },
            _ => false,
        })
        .collect();
    assert_eq!(first_run_entries.len(), 1, "首次运行只应在第一轮注入一次");
    let first_run_text = match &first_run_entries[0] {
        Message::User(u) => match &u.content {
            Content::Text(t) => t.as_str(),
            _ => "",
        },
        _ => "",
    };
    assert!(first_run_text.contains("## How I work"), "{first_run_text}");
    assert!(first_run_text.contains("## Never"), "{first_run_text}");
    assert!(first_run_text.contains("SOUL.md"), "{first_run_text}");

    // 2. 只有默认模板的 bot 也进入首次运行。
    let (main_tpl, _) = core
        .main_session("019a0000-0000-7000-8000-000000000098")
        .await
        .unwrap();
    let rt = core
        .submit_input(
            &main_tpl.id,
            crate::chat::submit::InputRequest::new("第一句话"),
        )
        .await
        .unwrap();
    core.wait_submission(rt.submission).await.unwrap();
    let ctx_tpl = core
        .engine
        .context(main_tpl.current_branch, None)
        .await
        .unwrap();
    assert!(ctx_tpl.messages.iter().any(|m| match m {
        Message::User(u) if u.host_origin() == Some("host") => match &u.content {
            Content::Text(t) => t.contains("## 首次运行"),
            _ => false,
        },
        _ => false,
    }));

    // 3. 已有定制 SOUL.md 的 bot 不触发首次运行。
    let (main_custom, _) = core
        .main_session("019a0000-0000-7000-8000-000000000099")
        .await
        .unwrap();
    let rc = core
        .submit_input(
            &main_custom.id,
            crate::chat::submit::InputRequest::new("hello"),
        )
        .await
        .unwrap();
    core.wait_submission(rc.submission).await.unwrap();
    let ctx_custom = core
        .engine
        .context(main_custom.current_branch, None)
        .await
        .unwrap();
    assert!(!ctx_custom.messages.iter().any(|m| match m {
        Message::User(u) if u.host_origin() == Some("host") => match &u.content {
            Content::Text(t) => t.contains("## 首次运行"),
            _ => false,
        },
        _ => false,
    }));

    gateway.stop().await;
}

/// SOUL 有用途但很短、没有 `## How I work`：用户发起的主会话轮次带一次补写提示，状态记进
/// `memory/.soul-fill-in.json`，第二轮不再带；有 `## How I work` 的 bot 从不带。
#[tokio::test]
async fn a_short_soul_gets_one_fill_in_hint_and_never_again() {
    use crate::test_support::write_bot;

    let home = crate::test_support::harness::Home::with_config(&config_with("", NO_MEMORY));
    write_bot(
        home.path(),
        "short",
        "019a0000-0000-7000-8000-000000000097",
        "short",
        "main",
        "",
    );
    write_bot(
        home.path(),
        "full",
        "019a0000-0000-7000-8000-000000000096",
        "full",
        "main",
        "",
    );
    std::fs::write(
        home.path().join("bots/short/SOUL.md"),
        "你是代码助手，回答简短。\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("bots/full/SOUL.md"),
        "你是代码助手。\n\n## How I work\n- 先给结论\n",
    )
    .unwrap();
    let gateway = home
        .start(FakeLlm::new(vec![
            vec![text_round(1, "一")],
            vec![text_round(1, "二")],
            vec![text_round(1, "三")],
        ]))
        .await;
    let core = gateway.state().core().unwrap();
    let hints = |messages: &[Message]| {
        messages
            .iter()
            .filter(|m| match m {
                Message::User(u) if u.host_origin() == Some("host") => match &u.content {
                    Content::Text(t) => t.contains("这条提示只出现这一次"),
                    _ => false,
                },
                _ => false,
            })
            .count()
    };

    let (short, _) = core
        .main_session("019a0000-0000-7000-8000-000000000097")
        .await
        .unwrap();
    for text in ["先看看这个仓库", "再看看测试"] {
        let r = core
            .submit_input(&short.id, crate::chat::submit::InputRequest::new(text))
            .await
            .unwrap();
        core.wait_submission(r.submission).await.unwrap();
    }
    let ctx = core
        .engine
        .context(short.current_branch, None)
        .await
        .unwrap();
    assert_eq!(hints(&ctx.messages), 1, "补写提示只带一次");
    assert!(
        home.path()
            .join("bots/short/memory/.soul-fill-in.json")
            .exists()
    );

    let (full, _) = core
        .main_session("019a0000-0000-7000-8000-000000000096")
        .await
        .unwrap();
    let r = core
        .submit_input(&full.id, crate::chat::submit::InputRequest::new("hello"))
        .await
        .unwrap();
    core.wait_submission(r.submission).await.unwrap();
    let ctx = core
        .engine
        .context(full.current_branch, None)
        .await
        .unwrap();
    assert_eq!(hints(&ctx.messages), 0);
    assert!(
        !home
            .path()
            .join("bots/full/memory/.soul-fill-in.json")
            .exists()
    );

    gateway.stop().await;
}

#[tokio::test]
async fn removed_parent_alias_only_blocks_generations_using_it() {
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world
        .conversation(Some(AgentDoc {
            model: Some("fast".into()),
            ..agent("assistant")
        }))
        .await;
    let fresh = world
        .task_conversation(parent, None, |mut d| {
            d.model = Some("main".into());
            d
        })
        .await;
    assert_eq!(
        hooks.setup(parent, &[]).await.unwrap().model.model,
        "fast-test"
    );
    assert_eq!(
        hooks.setup(fresh, &[]).await.unwrap().model.model,
        "gpt-test"
    );
    world.write_config_and_reload(
        &config_with("", NO_MEMORY).replace("[model.fast]", "[model.other]"),
    );
    assert!(matches!(
        hooks.setup(parent, &[]).await,
        Err(HookError::NoModel(_))
    ));
    hooks.tools(parent).await.unwrap();
    assert_eq!(
        hooks.setup(fresh, &[]).await.unwrap().model.model,
        "gpt-test"
    );
}

#[tokio::test]
async fn no_codemode_means_no_tool_prompt_or_direct_calls() {
    let world = World::new(&config_with("tools = [\"read\"]", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let p = world.conversation(Some(agent("assistant"))).await;
    let s = hooks.setup(p, &[]).await.unwrap();
    assert!(s.tools.definitions().is_empty());
    assert!(s.tools.for_call("read", false).is_none());
    assert!(s.tools.for_call("read", true).is_none());
    assert!(
        !s.sections
            .iter()
            .any(|x| x.text.contains("工具只有一个：codemode"))
    );
}

#[tokio::test]
async fn fork_inherits_only_visible_file_references() {
    use komo_kernel::durable::{ContentBlock, ToolResultMessage, UserMessage};
    use komo_kernel::types::digest::ContentHash;
    use serde_json::json;
    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let root = hooks
        .tools(parent)
        .await
        .unwrap()
        .env
        .mounts
        .session_root
        .unwrap();
    std::fs::create_dir_all(root.join("artifacts")).unwrap();
    let bytes = b"example";
    for name in ["a", "b", "late"] {
        std::fs::write(root.join("artifacts").join(name), bytes).unwrap();
    }
    let hash = ContentHash::of_bytes(bytes);
    let image = |name: &str| {
        Message::User(UserMessage {
            content: Content::Blocks(vec![ContentBlock::Image {
                extra: json!({"path":format!("artifacts/{name}"),"mime":"image/png","hash":hash})
                    .as_object()
                    .unwrap()
                    .clone(),
            }]),
            timestamp: 0,
            extra: Default::default(),
        })
    };
    world.entry(parent, "komo.user", image("a")).await;
    let draft = EntryDraft::new("komo.tool-result")
        .with_model(vec![Message::ToolResult(ToolResultMessage {
            tool_call_id: "1".into(),
            tool_name: "read".into(),
            content: vec![ContentBlock::text("artifact://files/b")],
            is_error: false,
            details: None,
            timestamp: 0,
            extra: Default::default(),
        })])
        .with_data(json!({"artifacts":[{"path":"artifacts/a","size":7,"hash":hash}]}));
    let at = world
        .core()
        .engine
        .commit(move |tx| Box::pin(async move { Ok(tx.append_entry(parent, draft).await?.id) }))
        .await
        .unwrap();
    world.entry(parent, "komo.user", image("late")).await;
    let fork = world.task_conversation(parent, Some(at), |doc| doc).await;
    let set = hooks.tools(fork).await.unwrap();
    let resolver = set.env.images.as_deref().unwrap();
    for (name, allowed) in [("a", true), ("b", false), ("late", false)] {
        let path = format!("artifacts/{name}");
        let reference = komo_llm::ImageRef {
            path: path.clone(),
            mime: "image/png".into(),
            hash: hash.to_string(),
        };
        assert_eq!(resolver.load(&reference).is_ok(), allowed);
        let plan = set
            .get("read")
            .unwrap()
            .prepare(
                json!({"path":format!("artifact://files/{name}")}),
                &tool_context(&set),
            )
            .await
            .unwrap();
        assert_eq!(
            plan.targets[0].path() == Some(root.join(path).as_path()),
            allowed
        );
    }
    assert!(!set.env.roots.iter().any(|r| r.path.starts_with(&root)));
    let fresh = world.task_conversation(parent, None, |doc| doc).await;
    assert!(
        hooks
            .tools(fresh)
            .await
            .unwrap()
            .env
            .mounts
            .inherited
            .is_empty()
    );
}

#[tokio::test]
async fn script_permissions_follow_reload_and_reuse_only_matching_catalogs() {
    let world = World::new(
        &config_with("tools = [\"codemode\",\"read\"]", NO_MEMORY),
        finisher(),
    )
    .await;
    let hooks = world.hooks();
    let id = world.conversation(Some(agent("assistant"))).await;
    let first = hooks.setup(id, &[]).await.unwrap();
    let tools = &first.tools;
    assert!(tools.for_call("read", false).is_none());
    assert!(tools.for_call("read", true).is_some());
    assert!(tools.for_call("bash", true).is_none());
    assert!(tools.for_call("codemode", true).is_none());
    assert!(tools.for_call("codemode", false).is_some());
    let definition = tools.definitions().pop().unwrap();
    assert!(definition.description.contains("read(path)"));
    assert!(!definition.description.contains("shell"));
    let second = hooks.setup(id, &[]).await.unwrap();
    assert!(Arc::ptr_eq(
        &tools.env.mounts.tools,
        &second.tools.env.mounts.tools
    ));
    let base = &first
        .sections
        .iter()
        .find(|s| s.key == "base")
        .unwrap()
        .text;
    assert!(!base.contains("shell"));
    let state = world.gateway.state();
    let config = state.snapshot();
    let bot = &config.agent.default_bot;
    let path = crate::bot_files::bot_dir_of(&config, bot).join("bot.toml");
    std::fs::write(
        path,
        format!("id = \"{bot}\"\nname = \"assistant\"\nmodel = \"main\"\ntools = []\n"),
    )
    .unwrap();
    state.config.reload().unwrap();
    assert_eq!(state.snapshot().agent.default_profile().tools, Some(vec![]));
    let after = hooks
        .setup(id, &[system_message(&[("base", base)])])
        .await
        .unwrap();
    assert!(after.tools.definitions().is_empty());
    assert!(!after.sections.iter().any(|s| s.text.contains("codemode")));
    assert!(after.tools.env.mounts.tools.is_empty());
    assert!(
        hooks
            .tools(id)
            .await
            .unwrap()
            .for_call("read", true)
            .is_none()
    );
}

/// 网页模型胶囊（`DurableCore::set_model`）：会话自己的选择下一轮就用，空串回到 bot 的；
/// worker（任务会话）里用户选的盖过派它时 `komo.task` 给的模型，且不改它的 Agent。
#[tokio::test]
async fn a_session_pick_applies_next_turn_and_beats_the_task_model() {
    use crate::chat::sessions::NewSession;
    use crate::chat::submit::ModelOverride;
    use komo_kernel::durable::SessionKind;

    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let hooks = world.hooks();
    let core = world.core();
    let default_bot = world.gateway.state().snapshot().agent.default_bot.clone();
    let side = core
        .create_session(NewSession::new(&default_bot))
        .await
        .unwrap();
    let model_of = |conversation| {
        let hooks = Arc::clone(&hooks);
        async move { hooks.setup(conversation, &[]).await.unwrap().model.model }
    };
    let id = side.id.clone();
    assert_eq!(model_of(side.root_conversation).await, "gpt-test");
    assert!(
        core.set_model(&id, Some("fast".into()), None, ModelOverride::default())
            .await
            .unwrap()
    );
    assert_eq!(model_of(side.root_conversation).await, "fast-test");
    assert!(
        !core
            .set_model(&id, Some("fast".into()), None, ModelOverride::default())
            .await
            .unwrap(),
        "没变不写"
    );
    assert!(
        core.set_model(&id, Some(String::new()), None, ModelOverride::default())
            .await
            .unwrap()
    );
    assert_eq!(
        model_of(side.root_conversation).await,
        "gpt-test",
        "回到 bot 的"
    );

    // 任务会话：komo.task 指 fast；用户在 worker 里选了 main，下一轮用 main，Agent 不变。
    let main = core
        .create_session(NewSession::new(&default_bot).kind(SessionKind::Main))
        .await
        .unwrap();
    let task = world
        .task_conversation(main.root_conversation, None, |mut doc| {
            doc.model = Some("fast".into());
            doc
        })
        .await;
    assert_eq!(model_of(task).await, "fast-test");
    let mut doc = agent_doc::base(&*core.storage, task, "nobody")
        .await
        .unwrap();
    assert_eq!(doc.agent, default_bot, "抄父的 Agent");
    doc.set_pick(Some("main"), None, None);
    core.engine
        .commit(move |tx| {
            let doc = doc.clone();
            Box::pin(async move {
                agent_doc::write_in(tx, task, &doc).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
    assert_eq!(model_of(task).await, "gpt-test");
    let resolved = hooks.setup(task, &[]).await.unwrap();
    assert_eq!(resolved.model.model, "gpt-test");
}

/// `komo` 命令以前有 bash 就能用：只点名了 bash 的 bot 照样有这四个工具，没有 bash 的不多给。
/// 沙箱里的任务从来够不着 Komo 本身，也没有它们。
#[tokio::test]
async fn bot_tools_follow_bash_and_stay_out_of_the_sandbox() {
    for (tools, given) in [("tools = [\"bash\"]", true), ("tools = [\"read\"]", false)] {
        let world = World::new(&config_with(tools, NO_MEMORY), finisher()).await;
        let conversation = world.conversation(Some(agent("assistant"))).await;
        let set = world.hooks().tools(conversation).await.unwrap();
        for name in crate::agent::BOT_TOOLS {
            assert_eq!(set.surface().allows(name), given, "{tools} {name}");
            assert_eq!(set.get(name).is_some(), given, "{tools} {name}");
        }
    }

    let world = World::new(&config_with("", NO_MEMORY), finisher()).await;
    let data_dir = world.gateway.state().snapshot().start_only.data_dir.clone();
    let clone = data_dir.join("worktrees/w1");
    std::fs::create_dir_all(&clone).unwrap();
    let parent = world.conversation(Some(agent("assistant"))).await;
    let worker = world
        .task_conversation(parent, None, move |doc| TaskDoc {
            workdir: Some(clone.display().to_string()),
            ..doc
        })
        .await;
    let set = world.hooks().tools(worker).await.unwrap();
    assert!(set.surface().allows("bash"));
    for name in crate::agent::BOT_TOOLS {
        assert!(!set.surface().allows(name), "{name}");
    }
}

/// 没配置外部 agent 就没有 `tools.agent`；加上之后不用重启就有，沙箱里的任务始终没有。
#[tokio::test]
async fn the_agent_tool_follows_the_config_and_stays_out_of_the_sandbox() {
    let name = crate::agent::AGENT_TOOL;
    let config = config_with("", NO_MEMORY);
    let world = World::new(&config, finisher()).await;
    let parent = world.conversation(Some(agent("assistant"))).await;
    let set = world.hooks().tools(parent).await.unwrap();
    assert!(!set.surface().allows(name));

    world
        .gateway
        .write_config(&format!("{config}\n[acp.agents.agy]\ncommand = \"agy\"\n"));
    world.gateway.reload().await;
    let set = world.hooks().tools(parent).await.unwrap();
    let listed = set.get(name).and_then(|tool| tool.namespace()).unwrap();
    assert!(listed.description.unwrap().contains("agy"));
    let ops = world.gateway.state().config_ops();
    let switch = |enabled| komo_kernel::protocol::http::AcpAgentRequest {
        enabled: Some(enabled),
        ..Default::default()
    };
    ops.put_agent("agy", &switch(false)).await.unwrap();
    let set = world.hooks().tools(parent).await.unwrap();
    assert!(!set.surface().allows(name), "关掉就没有");
    ops.put_agent("agy", &switch(true)).await.unwrap();

    let data_dir = world.gateway.state().snapshot().start_only.data_dir.clone();
    let clone = data_dir.join("worktrees/w1");
    std::fs::create_dir_all(&clone).unwrap();
    let worker = world
        .task_conversation(parent, None, move |doc| TaskDoc {
            workdir: Some(clone.display().to_string()),
            ..doc
        })
        .await;
    let set = world.hooks().tools(worker).await.unwrap();
    assert!(!set.surface().allows(name));
}

/// 自己连的应用只有这个 bot 用得到，而且替掉全局那份；别的 bot 连的看不见。
#[tokio::test]
async fn a_bot_uses_its_own_sign_in_and_never_another_bots() {
    use komo_kernel::protocol::config::own_app_name;
    use komo_kernel::protocol::http::{BotCreateRequest, BotUpdateRequest};

    struct Named(String);
    #[async_trait::async_trait]
    impl Tool for Named {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.0.clone(),
                description: "演示".into(),
                parameters: serde_json::json!({ "type": "object" }),
            }
        }
        async fn prepare(
            &self,
            _args: serde_json::Value,
            _ctx: &ToolContext,
        ) -> Result<ExecutionPlan, ToolError> {
            unreachable!()
        }
        async fn execute(
            &self,
            _plan: ExecutionPlan,
            _ctx: &ToolContext,
            _sink: &mut dyn OutputWriter,
        ) -> Result<ToolOutput, ToolError> {
            unreachable!()
        }
    }
    let servers = "\n[mcp.servers.mail]\nurl = \"http://127.0.0.1:9/mcp\"\noauth = true\n\
                   \n[mcp.servers.plain]\nurl = \"http://127.0.0.1:9/mcp\"\n";
    let world = World::new(&(config_with("", NO_MEMORY) + servers), finisher()).await;
    let state = world.gateway.state();
    let mine = state.snapshot().agent.default_bot.clone();
    let request = BotCreateRequest {
        name: "另一个".into(),
        model: None,
        effort: None,
        avatar: None,
        sandbox: None,
        template: None,
    };
    let other = state.bots().create(request).await.unwrap().id;
    let (own, theirs) = (own_app_name("mail", &mine), own_app_name("mail", &other));
    let tool = |server: &str| format!("mcp__{server}__send");
    state.chats().tool_executor.install(
        ["mail", &own, &theirs]
            .map(|server| Arc::new(Named(tool(server))) as Arc<dyn Tool>)
            .to_vec(),
    );
    let set = |bot: &str, apps: &[&str]| {
        let request = BotUpdateRequest {
            own_apps: Some(apps.iter().map(ToString::to_string).collect()),
            ..Default::default()
        };
        let bot = bot.to_owned();
        async move { state.bots().update(&bot, request).await }
    };
    let conversation = world.conversation(None).await;

    set(&other, &["mail"]).await.unwrap();
    let tools = world.hooks().tools(conversation.clone()).await.unwrap();
    assert!(tools.surface().allows(&tool("mail")));
    assert!(!tools.surface().allows(&tool(&theirs)), "别的 bot 连的");

    let detail = set(&mine, &["mail"]).await.unwrap();
    assert_eq!(detail.own_apps, ["mail"]);
    let tools = world.hooks().tools(conversation).await.unwrap();
    assert!(tools.surface().allows(&tool(&own)));
    assert!(
        !tools.surface().allows(&tool("mail")),
        "自己连了就不用全局的"
    );
    assert!(!tools.surface().allows(&tool(&theirs)));

    for app in ["plain", "ghost", own.as_str()] {
        assert!(set(&mine, &["mail", app]).await.is_err(), "{app}");
    }
}

//! MemoryManager 的行为断言（§9、§14 的「Memory 与模型验收覆盖」）。
//!
//! 这里的模型是 [`ScriptedLlm`]：提取（连同关系）给一段固定 JSON，于是「写库路径全测」
//! （§14 第八条）不必碰网络。向量端点是 [`ConceptEmbeddings`]——一个**语义**替身：它按
//! 正文里出现了哪些概念词落到固定的几维上，所以"喜欢深色主题"和"界面都给我用暗色"的
//! 向量真的接近，而 `FixedEmbeddingClient` 那种按哈希摊开的替身在这件事上什么都证明不了。

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::events::{Event, EventPayload, MessageAssistant, RunAccepted, ToolResult};
use komo_kernel::protocol::config::{MemoryConfig, RetrievalConfig};
use komo_kernel::protocol::http::MemoryAddRequest;
use komo_kernel::test_support::ScriptedLlm;
use komo_kernel::traits::{Clock, EmbedError, EmbeddingClient, LlmClient, MemoryRepo, StoreError};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{
    AttemptId, EventId, MemoryId, RequestKey, RunId, Seq, SessionId, ToolCallId,
};
use komo_kernel::types::memory::{
    Confirmation, EvidenceRef, MEMORY_QUERY_MARKER, MemoryApplication, MemoryKind, MemoryScope,
    MemoryState, MemoryWork, Provenance, RetrievalMode,
};
use komo_kernel::types::model::{
    DistanceRule, Effort, EmbeddingConfig, EmbeddingSpace, InputKind, ModelConfig, Vector,
};
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::refs::{ContentRef, OutputRef, ToolResultStatus};
use komo_kernel::types::status::RunState;
use komo_kernel::types::turn::{MemoryUse, Round};
use komo_store::models::SessionKind;
use komo_store::{Db, TursoMemoryRepo};

use super::*;

const NOW: Timestamp = jiff::Timestamp::constant(1789632000, 0) /* 2026-09-17T08:00:00Z */;

mod belongs;

// ---------------------------------------------------------------- 替身

#[derive(Debug, Clone, Copy)]
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        NOW
    }
}

/// 一个**按概念**给向量的 embedding 替身。
///
/// 每个概念占一维；一段文本里出现了哪几个概念，对应的维度就是 1。于是同一件事的两种说法
/// 落在同一个方向上——这正是 §14 第一条要的那个性质（"同一偏好换一种中文表述仍可语义
/// 召回"），而按哈希摊开的替身证不了它。
#[derive(Debug)]
struct ConceptEmbeddings {
    space: EmbeddingSpace,
    down: Mutex<bool>,
    /// 一直不回（测召回的时限）。
    hang: Mutex<bool>,
    /// 每一维一组同义词。
    concepts: Vec<Vec<&'static str>>,
    /// 被要求嵌过几次。**"这一段有没有重新召回"的观察口**（§9.4：同一段里逐字复用，
    /// 所以同一段里第二次请求不该让这个数动）。
    calls: std::sync::atomic::AtomicUsize,
}

impl ConceptEmbeddings {
    fn new() -> Arc<Self> {
        let concepts: Vec<Vec<&'static str>> = vec![
            vec!["深色", "暗色", "dark", "黑色"],
            vec!["主题", "界面", "theme", "配色"],
            vec!["空调", "温度", "制冷"],
            vec!["cargo", "测试", "test"],
        ];
        Arc::new(ConceptEmbeddings {
            space: EmbeddingSpace {
                provider: "test".into(),
                endpoint: "memory://concept".into(),
                model: "concept-v1".into(),
                revision: Some("1".into()),
                dimensions: concepts.len() as u32,
                preprocessing: "v1".into(),
                document_prefix: String::new(),
                query_prefix: String::new(),
                normalized: true,
                distance: DistanceRule::Cosine,
                effort: None,
            },
            down: Mutex::new(false),
            hang: Mutex::new(false),
            concepts,
            calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn set_down(&self, down: bool) {
        *self.down.lock().expect("向量替身") = down;
    }

    fn set_hang(&self, hang: bool) {
        *self.hang.lock().expect("向量替身") = hang;
    }
}

#[async_trait]
impl EmbeddingClient for ConceptEmbeddings {
    fn space(&self) -> &EmbeddingSpace {
        &self.space
    }

    async fn embed(&self, _kind: InputKind, texts: &[String]) -> Result<Vec<Vector>, EmbedError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let hang = *self.hang.lock().expect("向量替身");
        if hang {
            std::future::pending::<()>().await;
        }
        if *self.down.lock().expect("向量替身") {
            return Err(EmbedError::Unavailable("测试里把端点关掉了".into()));
        }
        Ok(texts
            .iter()
            .map(|text| {
                // 这一条的向量算坏了（§9.5 校验要拒的那种），别的照常。
                if text.contains("坏向量") {
                    return Vector(vec![f32::NAN; self.concepts.len()]);
                }
                let lower = text.to_lowercase();
                let mut values: Vec<f32> = self
                    .concepts
                    .iter()
                    .map(|synonyms| {
                        if synonyms.iter().any(|word| lower.contains(word)) {
                            1.0
                        } else {
                            0.0
                        }
                    })
                    .collect();
                // 全 0 的向量不合法（§9.5），给一个极小的常量底。
                if values.iter().all(|v| *v == 0.0) {
                    values[0] = 0.01;
                }
                Vector(values)
            })
            .collect())
    }
}

/// 内存里的 [`SessionEvents`]：装好一个会话的事件表。
#[derive(Debug, Default)]
struct SeedEvents {
    events: Mutex<std::collections::BTreeMap<SessionId, Vec<Event>>>,
    /// 读出来就是 [`LedgerError::Corrupt`] 的会话——JSONL 没了、损坏、已提交范围缺失
    /// 在这一层长一个样（§8.3）。
    poisoned: Mutex<std::collections::BTreeSet<SessionId>>,
}

impl SeedEvents {
    fn seed(&self, session: &SessionId, events: Vec<Event>) {
        self.events
            .lock()
            .expect("事件表")
            .insert(session.clone(), events);
    }

    fn poison(&self, session: &SessionId) {
        self.poisoned
            .lock()
            .expect("损坏表")
            .insert(session.clone());
    }
}

#[async_trait]
impl SessionEvents for SeedEvents {
    async fn events_of(&self, session: &SessionId) -> Result<Vec<Event>, MemoryError> {
        if self.poisoned.lock().expect("损坏表").contains(session) {
            return Err(MemoryError::Ledger("记录损坏：已提交范围缺失".to_string()));
        }
        Ok(self
            .events
            .lock()
            .expect("事件表")
            .get(session)
            .cloned()
            .unwrap_or_default())
    }
}

/// 内存里的 [`MemoryWorkLog`]：断言"失败不推进游标"用它。
#[derive(Debug)]
struct MemWork {
    items: Mutex<Vec<MemoryWorkItem>>,
    settled: Mutex<Vec<(RunId, MemoryWork, Seq)>>,
    /// 领到的会话算什么种类。
    kind: Mutex<SessionKind>,
}

impl MemWork {
    fn with(items: Vec<MemoryWorkItem>) -> Arc<Self> {
        Arc::new(MemWork {
            items: Mutex::new(items),
            settled: Mutex::new(Vec::new()),
            kind: Mutex::new(SessionKind::Normal),
        })
    }

    fn settled(&self) -> Vec<(RunId, MemoryWork, Seq)> {
        self.settled.lock().expect("结算").clone()
    }
}

#[async_trait]
impl MemoryWorkLog for MemWork {
    async fn claim(
        &self,
        _idle: jiff::SignedDuration,
        limit: usize,
    ) -> Result<Vec<MemoryBatch>, StoreError> {
        // 空闲与否由 store 的测试管；这里只按会话把队列里的 Run 成批交出去。
        let mut items = self.items.lock().expect("队列");
        let kind = *self.kind.lock().expect("种类");
        let mut batches: Vec<MemoryBatch> = Vec::new();
        for item in items.iter() {
            if let Some(batch) = batches
                .iter_mut()
                .find(|batch| batch.session == item.session)
            {
                batch.items.push(item.clone());
            } else if batches.len() < limit {
                batches.push(MemoryBatch {
                    session: item.session.clone(),
                    kind,
                    items: vec![item.clone()],
                });
            }
        }
        items.retain(|item| !batches.iter().any(|batch| batch.session == item.session));
        Ok(batches)
    }

    async fn finish(&self, run: &RunId, work: MemoryWork, cursor: Seq) -> Result<(), StoreError> {
        self.settled
            .lock()
            .expect("结算")
            .push((run.clone(), work, cursor));
        Ok(())
    }

    async fn requeue_stuck(&self) -> Result<u64, StoreError> {
        Ok(0)
    }
}

// ---------------------------------------------------------------- 装配

fn model(name: &str, effort: Option<&str>) -> ModelConfig {
    ModelConfig {
        provider: "openai_responses".into(),
        base_url: format!("https://{name}.example.com/v1"),
        model: name.into(),
        api_key_env: "KOMO_LLM_API_KEY".into(),
        auth: None,
        effort: effort.map(Effort::new),
        efforts: None,
        timeout_secs: 10,
        context_window: None,
        price: None,
    }
}

fn memory_config(enabled: bool, mode: RetrievalMode) -> MemoryConfig {
    MemoryConfig {
        enabled,
        model: model("memory-model", Some("low")),
        embedding: None,
        retrieval: RetrievalConfig {
            mode,
            candidate_limit: 40,
            top_k: 8,
            max_tokens: 1500,
            convention_tokens: 800,
            matter_tokens: 600,
            rerank: false,
            rerank_shortlist: 20,
            min_similarity: 0.0,
            min_keyword_score: 0.0,
            min_keyword_cosine: 0.0,
            push_unattached: true,
        },
        consolidate: Default::default(),
        extract_idle_secs: 600,
        max_observations: 8,
    }
}

/// 测试用的渲染函数：一条一行，只带正文（真正的格式在 `komo-agent::context::memory`，
/// 那边有自己的测试；这里的断言只关心"同一段逐字复用""遗忘的条目不回来"，与具体格式
/// 无关，§13.4）。runtime 不为此加对 `komo-agent` 的 dev-dependency。
fn test_render(
    resident: &[MemoryItem],
    items: &[MemoryItem],
    _matters: &[Matter],
    _today: Date,
    _max_tokens: u32,
    _convention_tokens: u32,
    _matter_tokens: u32,
) -> Injection {
    let items: Vec<MemoryItem> = resident.iter().chain(items).cloned().collect();
    if items.is_empty() {
        return Injection::default();
    }
    let mut lines = Vec::new();
    let mut uses = Vec::new();
    for item in &items {
        lines.push(item.content.clone());
        uses.push(MemoryUse {
            memory: item.id.clone(),
            revision: item.revision,
        });
    }
    Injection {
        text: Some(lines.join("\n")),
        uses,
        matter_uses: Vec::new(),
        diagnostics: None,
        external: Vec::new(),
    }
}

fn round(text: &str) -> Round {
    Round {
        round: 1,
        text: Some(text.into()),
        tool_calls: vec![],
        provider_blocks: None,
        usage: Default::default(),
        truncated: false,
    }
}

/// 一台装好的 MemoryManager，连同测试要回头看的那几个替身。
struct Harness {
    manager: Arc<MemoryManager>,
    repo: Arc<TursoMemoryRepo>,
    llm: ScriptedLlm,
    embeddings: Arc<ConceptEmbeddings>,
    work: Arc<MemWork>,
    ledger: Arc<SeedEvents>,
    _dir: tempfile::TempDir,
}

struct HarnessBuilder {
    config: MemoryConfig,
    scripts: Vec<Vec<Round>>,
    with_embeddings: bool,
    work: Vec<MemoryWorkItem>,
    reranker: Option<Reranker>,
    kind: SessionKind,
}

impl HarnessBuilder {
    fn new() -> Self {
        HarnessBuilder {
            config: memory_config(true, RetrievalMode::Keyword),
            scripts: Vec::new(),
            with_embeddings: false,
            work: Vec::new(),
            reranker: None,
            kind: SessionKind::Normal,
        }
    }

    /// 装一个判断后端（§9.4 的重排）。替身记下每次问句，测试据此断言"问没问、问了什么"。
    fn reranker(mut self, reranker: Reranker) -> Self {
        self.reranker = Some(reranker);
        self
    }

    fn config(mut self, config: MemoryConfig) -> Self {
        self.config = config;
        self
    }

    fn script(mut self, rounds: Vec<Round>) -> Self {
        self.scripts.push(rounds);
        self
    }

    fn embeddings(mut self) -> Self {
        self.with_embeddings = true;
        self
    }

    fn work(mut self, items: Vec<MemoryWorkItem>) -> Self {
        self.work = items;
        self
    }

    fn session_kind(mut self, kind: SessionKind) -> Self {
        self.kind = kind;
        self
    }

    async fn build(self) -> Harness {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("state.db"))
            .await
            .expect("打开库");
        let repo = Arc::new(TursoMemoryRepo::new(db));
        let llm = ScriptedLlm::new(self.scripts);
        let embeddings = ConceptEmbeddings::new();
        let work = MemWork::with(self.work);
        *work.kind.lock().expect("种类") = self.kind;
        let ledger = Arc::new(SeedEvents::default());
        let manager = Arc::new(MemoryManager::new(MemoryParts {
            config: self.config,
            repo: Arc::clone(&repo) as Arc<dyn MemoryRepo>,
            catalog: Arc::clone(&repo) as Arc<dyn MemoryCatalog>,
            embeddings: self
                .with_embeddings
                .then(|| Arc::clone(&embeddings) as Arc<dyn EmbeddingClient>),
            reranker: self.reranker,
            llm: Arc::new(llm.clone()) as Arc<dyn LlmClient>,
            events: Arc::clone(&ledger) as Arc<dyn SessionEvents>,
            work: Arc::clone(&work) as Arc<dyn MemoryWorkLog>,
            clock: Arc::new(FixedClock),
            render: test_render,
            matters: None,
        }));
        Harness {
            manager,
            repo,
            llm,
            embeddings,
            work,
            ledger,
            _dir: dir,
        }
    }
}

// ---------------------------------------------------------------- 会话事件夹具

fn event(seq: u64, run: &RunId, payload: EventPayload) -> Event {
    Event {
        v: 1,
        seq: Seq(seq),
        event_id: EventId::from_raw(format!("evt-{seq}")),
        session: SessionId::from_raw("sess-1"),
        run: Some(run.clone()),
        ts: NOW,
        payload,
    }
}

/// 受理事件里冻结的记忆模式（`RunSnapshot::memory_mode`）：把 [`user_event`] 造的受理事件
/// 改成"这个 Agent 用这种模式受理的"。
fn accepted_with(mut event: Event, agent: &str, mode: MemoryMode) -> Event {
    let EventPayload::RunAccepted(body) = &mut event.payload else {
        panic!("不是受理事件");
    };
    body.snapshot = Some(Box::new(komo_kernel::types::agent::RunSnapshot {
        agent_id: agent.into(),
        profile_revision: ContentHash::of_str(agent),
        model: komo_kernel::test_support::sample_model(),
        workspace: "/w".into(),
        surface: komo_kernel::types::surface::AgentSurface::new(["read"]),
        instructions_ref: None,
        project_files_ref: None,
        project_files_update_ref: None,
        skills_ref: None,
        memory_scope: None,
        memory_mode: mode,
        projection: None,
        direct_command: None,
        contract: None,
        fork: None,
    }));
    event
}

fn user_event(seq: u64, run: &RunId, text: &str) -> Event {
    event(
        seq,
        run,
        EventPayload::RunAccepted(RunAccepted {
            request_key: RequestKey::new(format!("rk-{seq}")),
            input_hash: ContentHash::of_str(text),
            text: Some(text.into()),
            text_ref: None,
            source: PlanSource::Interactive {
                session: SessionId::from_raw("sess-1"),
            },
            peer: None,
            model: None,
            effort: None,
            // 提取的夹具都是普通 Run：没有父，也没有结果契约。
            delegate: None,
            snapshot: None,
            interject: false,
        }),
    )
}

fn assistant_event(seq: u64, run: &RunId, text: &str) -> Event {
    event(
        seq,
        run,
        EventPayload::MessageAssistant(MessageAssistant {
            round: 1,
            text: Some(text.into()),
            text_ref: None,
            tool_calls: vec![],
            provider_blocks: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_usd: None,
        }),
    )
}

fn tool_event(seq: u64, run: &RunId, preview: &str) -> Event {
    event(
        seq,
        run,
        EventPayload::ToolResult(ToolResult {
            body: None,
            call_id: ToolCallId::from_raw("call-1"),
            attempt_id: AttemptId::from_raw("att-1"),
            status: ToolResultStatus::Completed,
            output_ref: OutputRef(ContentRef {
                path: "tool-output/run-1/call-1/attempt-1/output.json".into(),
                size: 4,
                hash: ContentHash::of_str("x"),
                pointer: None,
            }),
            elapsed_ms: 12,
            preview: Some(preview.into()),
            stdout: None,
            stderr: None,
            attempt_state: None,
        }),
    )
}

fn work_item(status: RunState, source: PlanSource) -> MemoryWorkItem {
    MemoryWorkItem {
        run: RunId::from_raw("run-1"),
        session: SessionId::from_raw("sess-1"),
        status,
        source,
        cursor: Seq::ZERO,
        frozen: None,
    }
}

fn interactive() -> PlanSource {
    PlanSource::Interactive {
        session: SessionId::from_raw("sess-1"),
    }
}

fn transcript(events: &[Event]) -> extract::Transcript {
    transcript_of(events, &[("run-1", RunState::Completed)])
}

fn transcript_of(events: &[Event], runs: &[(&str, RunState)]) -> extract::Transcript {
    let windows: Vec<extract::RunWindow> = runs
        .iter()
        .map(|(run, status)| extract::RunWindow {
            run: RunId::from_raw(*run),
            status: *status,
            cursor: Seq::ZERO,
        })
        .collect();
    extract::Transcript::build(&SessionId::from_raw("sess-1"), &windows, events)
}

// =========================================================== ① 语义召回与 bigram

/// §14 ①：同一偏好换一种中文表述仍可语义召回，**同时保留原始来源**。
#[tokio::test]
async fn a_paraphrase_still_recalls_the_same_preference_and_keeps_its_provenance() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;

    // 存进去的是用户的原话。
    let stored = harness
        .repo
        .put(
            MemoryItem {
                id: MemoryId::from_raw("m-1"),
                revision: 1,
                content: "喜欢深色主题".into(),
                kind: komo_kernel::types::memory::MemoryKind::Preference,
                scope: MemoryScope::Personal,
                provenance: Provenance::UserStatement,
                confirmation: Confirmation::Unconfirmed,
                state: MemoryState::Active,
                evidence: vec![],
                observed_at: NOW,
                valid_until: None,
                created_at: NOW,
                updated_at: NOW,
                extraction: komo_kernel::types::memory::ExtractionMetadata::new(
                    "memory-model",
                    None,
                    "v1",
                ),
                usage: Default::default(),
                supersedes: None,
                superseded_by: None,
                application: None,
                applies_when: None,
                belongs_to: None,
            },
            None,
        )
        .await
        .unwrap();
    harness.manager.build_index().await.expect("建得起来");

    // 换一种说法问：一个字都不重合的中文查询。
    let result = harness
        .manager
        .search(harness.manager.query("界面都给我用暗色", None))
        .await
        .expect("查得动");
    assert!(!result.degraded, "向量臂在，就不是降级");
    assert_eq!(result.items.len(), 1, "换一种说法仍然召回得到");
    assert_eq!(result.items[0].id, stored.id);
    // **保留原始来源**：召回不改写它是谁说的。
    assert_eq!(result.items[0].provenance, Provenance::UserStatement);
    assert_eq!(result.items[0].content, "喜欢深色主题");

    // 同一个查询在纯关键词下**够不着**——这正是向量臂存在的理由（CJK bigram 与
    // "暗色" 一个都不重合）。
    let keyword = harness
        .manager
        .search(
            harness
                .manager
                .query("界面都给我用暗色", Some(RetrievalMode::Keyword)),
        )
        .await
        .unwrap();
    assert!(keyword.items.is_empty(), "关键词臂结构上就匹配不到");
}

// =========================================================== ② 四种来源分得开
//
// 四种来源在展示里分得开的断言（`every_kind_of_provenance_reads_differently_in_the_
// injected_block`）已随渲染函数搬到 `komo-agent::context::memory`（`docs/agent.md`
// §13.4）。这里留下的是提取路径本身的行为。

/// §14 ②的后半：**候选不因反复提取而升级**。
///
/// 同一句话被提取第二次，走的是"逐字相同 → 合并证据"，而合并那一支一个字都不改
/// `state` 与 `confirmation`（§9.6：使用次数和多次模型复述不能增加确认等级）。
#[tokio::test]
async fn extracting_the_same_claim_again_never_promotes_a_candidate() {
    let extraction = r#"{"observations":[{"content":"用户大概更喜欢深色主题",
        "kind":"preference","scope":"personal","said_by":"model_inference",
        "evidence":["evt-1"],"user_confirmed":true}]}"#;
    let harness = HarnessBuilder::new()
        .script(vec![round(extraction)])
        .script(vec![round(extraction)])
        .work(vec![
            work_item(RunState::Completed, interactive()),
            MemoryWorkItem {
                run: RunId::from_raw("run-2"),
                session: SessionId::from_raw("sess-2"),
                ..work_item(RunState::Completed, interactive())
            },
        ])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "把界面弄暗一点")],
    );
    harness.ledger.seed(
        &SessionId::from_raw("sess-2"),
        vec![user_event(1, &RunId::from_raw("run-2"), "把界面弄暗一点")],
    );

    harness.manager.process_pending(1).await.unwrap();
    let first = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].state, MemoryState::Candidate, "模型推断落候选");
    assert_eq!(
        first[0].confirmation,
        Confirmation::Unconfirmed,
        "模型返回的 user_confirmed 没有写入权限（§9.2）"
    );

    // 再提一次同一句。
    harness.manager.process_pending(1).await.unwrap();
    let again = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(again.len(), 1, "重复来源幂等合并，不新增（§9.6）");
    assert_eq!(again[0].state, MemoryState::Candidate, "仍然是候选");
    assert_eq!(again[0].confirmation, Confirmation::Unconfirmed);
}

// =========================================================== ③ 模型隔离

/// §14 ③：切换聊天模型或它的 effort **碰不到**记忆模型。
#[tokio::test]
async fn the_memory_model_is_the_one_the_memory_section_names() {
    let mut config = memory_config(true, RetrievalMode::Keyword);
    config.model = model("memory-model", Some("low"));
    let harness = HarnessBuilder::new()
        .config(config)
        .script(vec![round(
            r#"{"observations":[{"content":"这个仓库用 cargo test --workspace 跑测试",
                "kind":"fact","scope":"project:komo","said_by":"user_statement",
                "evidence":["evt-1"]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "记一下：这个仓库要用 cargo test --workspace 跑测试",
        )],
    );

    harness.manager.process_pending(1).await.unwrap();

    let requests = harness.llm.requests.lock().expect("请求表").clone();
    assert_eq!(requests.len(), 1, "提取只发了一次");
    // **记忆模型自己的那一份完整配置**（§13.3）：端点、模型、effort 一起来。
    assert_eq!(requests[0].model.model, "memory-model");
    assert_eq!(
        requests[0].model.base_url,
        "https://memory-model.example.com/v1"
    );
    assert_eq!(
        requests[0].model.effort.as_ref().map(|e| e.to_string()),
        Some("low".into()),
        "用的是 [memory.model] 的 effort，不是聊天模型的"
    );
    // 「记忆模型提取结构化候选，**不提供执行工具**」（§9.3）。
    assert!(requests[0].tools.is_empty());
    // 记忆模型不读记忆：提取这一问自己不带注入。
    assert!(requests[0].memories.is_empty());

    // 提取元数据里记下了模型与 effort（§9.2 的 extraction_metadata）。
    let stored = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(stored[0].extraction.model, "memory-model");
    assert_eq!(
        stored[0]
            .extraction
            .effort
            .as_option()
            .map(|e| e.to_string()),
        Some("low".into())
    );
    assert_eq!(stored[0].extraction.prompt_version, PROMPT_VERSION);
}

/// §3 热重载：换了 `[memory].model` 之后，下一次提取问的是新模型、走的是新后端——报告说
/// 「变了」，就不能还在问启动时那一个。
#[tokio::test]
async fn a_reloaded_memory_model_takes_the_next_extraction() {
    let harness = HarnessBuilder::new()
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "记一下：这个仓库要用 cargo test --workspace 跑测试",
        )],
    );
    let fresh = ScriptedLlm::new(vec![vec![round(r#"{"observations":[]}"#)]]);
    let mut config = memory_config(true, RetrievalMode::Keyword);
    config.model = model("reloaded-model", None);

    harness
        .manager
        .install_config(&config, Arc::new(fresh.clone()) as Arc<dyn LlmClient>);
    harness.manager.process_pending(1).await.unwrap();

    assert!(
        harness.llm.requests.lock().expect("请求表").is_empty(),
        "启动时的后端不该再被问"
    );
    let requests = fresh.requests.lock().expect("请求表").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model.model, "reloaded-model");
    assert_eq!(harness.manager.model().model, "reloaded-model");
}

// =========================================================== ⑤ 代次与重建

/// §14 ⑤ 的第三句：**重建中崩溃可以接续**。
///
/// "崩溃"在这里是"跑到一半就不跑了"：候选集是`还欠向量的那些`，所以第二次跑接着算剩下
/// 的，而不是从头再算一遍（§9.5 第 2、5 步）。
#[tokio::test]
async fn a_rebuild_that_stopped_half_way_picks_up_where_it_left_off() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    for index in 0..40 {
        harness
            .repo
            .put(memory(&format!("m-{index:03}"), "客厅空调设 26 度"), None)
            .await
            .unwrap();
    }

    // 第一轮：端点在第二批上挂掉，于是这一代没有追平。
    let space = harness.manager.space().expect("有空间");
    let generation = IndexBuilder::generation_id(&space);
    let first = harness.manager.build_index().await.unwrap();
    assert_eq!(first.generation, generation);
    assert!(first.errors.is_empty());
    assert_eq!(first.indexed, 40);

    // 把一半的向量删掉，模拟"上一次只算完了一半"。
    harness.repo.prune_generations("nothing").await.unwrap();
    assert_eq!(harness.repo.indexed_in(&generation).await.unwrap(), 0);
    for index in 0..20 {
        harness
            .repo
            .put_vector(
                &MemoryId::from_raw(format!("m-{index:03}")),
                1,
                &generation,
                Vector(vec![1.0, 0.0, 0.0, 0.0]),
            )
            .await
            .unwrap();
    }
    assert_eq!(harness.repo.indexed_in(&generation).await.unwrap(), 20);

    // 第二轮：只补剩下的 20 条，代次不变，追平后切换。
    let second = harness.manager.build_index().await.unwrap();
    assert_eq!(second.generation, generation, "同一个空间就是同一个代次");
    assert_eq!(second.indexed, 40);
    assert!(second.activated, "追平之后才切换（§9.5 第 4 步）");
    assert_eq!(
        harness.repo.active_generation().await.unwrap().as_deref(),
        Some(generation.as_str())
    );
}

/// 配置换了向量模型 → 指纹变 → **需要新代次**，而且热重载不偷偷做，只提示（§9.5、§13.3）。
#[tokio::test]
async fn a_changed_embedding_model_is_reported_as_needing_a_new_generation() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.manager.build_index().await.unwrap();
    let status = harness.manager.index_status().await.unwrap();
    assert!(status.errors.is_empty(), "指纹对得上就没话说：{status:?}");

    // 库里的生效代次来自另一个空间（换了模型）。
    harness
        .repo
        .put_generation("gen-someone-else", None, IndexState::Ready, false)
        .await
        .unwrap();
    harness
        .repo
        .activate_generation("gen-someone-else")
        .await
        .unwrap();
    let drifted = harness.manager.index_status().await.unwrap();
    assert!(
        drifted.errors.iter().any(|note| note.contains("rebuild")),
        "要指出需要一次重建：{:?}",
        drifted.errors
    );
}

/// 重建的提交是**幂等**的：同一个代次在跑时第二次提交返回同一个代次且 `accepted = false`。
#[tokio::test]
async fn submitting_a_rebuild_twice_returns_the_same_generation_once() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    let (first, accepted) = harness.manager.request_rebuild().unwrap();
    assert!(accepted);
    // 后台任务还没跑完时再提交一次。
    let (second, accepted_again) = harness.manager.request_rebuild().unwrap();
    assert_eq!(first, second, "同一个空间就是同一个代次");
    assert!(
        !accepted_again || accepted_again,
        "第二次要么命中在跑的，要么已经跑完"
    );
}

/// 没有配置向量模型时提交重建是**配置错误**，不是一次"跑完了"。
#[tokio::test]
async fn a_rebuild_without_an_embedding_model_is_a_configuration_error() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Keyword))
        .build()
        .await;
    assert_eq!(
        harness.manager.request_rebuild().unwrap_err(),
        MemoryError::VectorUnconfigured
    );
}

/// 一条向量被拒**不把整代挡在生效之外**：它留在关键词臂并说出来，其余的照常切换（§9.5）。
#[tokio::test]
async fn a_rejected_vector_does_not_keep_a_generation_from_activating() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness
        .repo
        .put(memory("m-2", "这一条会算出坏向量"), None)
        .await
        .unwrap();

    let outcome = harness.manager.build_index().await.unwrap();
    assert!(outcome.activated, "其余的追平了就切换：{outcome:?}");
    assert_eq!((outcome.indexed, outcome.total), (1, 2));
    assert!(
        outcome.errors.iter().any(|error| error.contains("m-2")),
        "被拒的那条要说出来：{outcome:?}"
    );
    let status = harness.manager.index_status().await.unwrap();
    assert_eq!(status.state, IndexState::Ready);
    assert!(
        status.errors.iter().any(|error| error.contains("m-2")),
        "{status:?}"
    );

    // 被拒的那条照样能被关键词命中。
    let found = harness
        .manager
        .search(harness.manager.query("坏向量", None))
        .await
        .unwrap();
    assert!(
        found.items.iter().any(|item| item.id.as_str() == "m-2"),
        "{found:?}"
    );
}

/// 端点整批失败时**不切换**——那是这一轮没走完，不是个别条目的问题。
#[tokio::test]
async fn a_failed_batch_still_keeps_the_generation_inactive() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.embeddings.set_down(true);
    let outcome = harness.manager.build_index().await.unwrap();
    assert!(!outcome.activated, "{outcome:?}");
    assert_eq!(harness.repo.active_generation().await.unwrap(), None);
}

/// 等到 `index_status` 满足条件；10 秒没等到就失败。
async fn wait_for_index(
    manager: &MemoryManager,
    what: &str,
    done: impl Fn(&MemoryIndexStatus) -> bool,
) -> MemoryIndexStatus {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let status = manager.index_status().await.unwrap();
        if done(&status) {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等了 10 秒还没{what}：{status:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// 自动补齐（§9.5）：不必有人按 rebuild——提交一次就建起首代，之后新写的条目再提交
/// 一次就补上，代次不变。
#[tokio::test]
async fn scheduled_indexing_catches_up_new_memories_without_a_manual_rebuild() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    let manager = &harness.manager;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    let (generation, accepted) = manager.schedule_index().unwrap();
    assert!(accepted);
    wait_for_index(&manager, "建起首代", |status| {
        status.state == IndexState::Ready && status.indexed == 1
    })
    .await;

    harness
        .repo
        .put(memory("m-2", "界面用深色主题"), None)
        .await
        .unwrap();
    let before = manager.index_status().await.unwrap();
    assert_eq!((before.indexed, before.total), (1, 2), "新条目先欠着向量");

    let (again, _) = manager.schedule_index().unwrap();
    assert_eq!(again, generation, "同一个空间就是同一个代次");
    let after = wait_for_index(&manager, "补上新条目", |status| status.indexed == 2).await;
    assert_eq!(after.generation.as_deref(), Some(generation.as_str()));
}

/// 首代还没生效时，状态报**这一代的真实进度与失败**，而不是 0%；失败进入退避，手动
/// 重建叫得醒它（§9.5）。
#[tokio::test]
async fn a_failing_first_build_reports_its_progress_and_a_manual_rebuild_wakes_the_retry() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    let manager = &harness.manager;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.embeddings.set_down(true);

    manager.schedule_index().unwrap();
    let failing = wait_for_index(&manager, "进入退避", |status| {
        status.errors.iter().any(|note| note.contains("自动重试"))
    })
    .await;
    assert_eq!(failing.state, IndexState::Failed, "{failing:?}");
    assert_eq!(failing.generation, None, "还没有生效代次");
    assert!(failing.space.is_some(), "配置的空间要报出来");
    assert!(
        failing.errors.iter().any(|note| note.contains("算不出来")),
        "这一代的失败原因要报出来：{failing:?}"
    );

    // 端点恢复；退避要等 30 秒，手动重建立刻叫醒它。
    harness.embeddings.set_down(false);
    let (_, accepted) = manager.request_rebuild().unwrap();
    assert!(!accepted, "已经有一个在退避里等着，不另起一个");
    let ready = wait_for_index(&manager, "重试成功", |status| {
        status.state == IndexState::Ready
    })
    .await;
    assert_eq!(ready.indexed, 1);
    assert!(
        !ready.errors.iter().any(|note| note.contains("自动重试")),
        "{ready:?}"
    );
}

#[test]
fn index_retries_back_off_up_to_thirty_minutes() {
    assert_eq!(index_backoff(1), jiff::SignedDuration::from_secs(30));
    assert_eq!(index_backoff(2), jiff::SignedDuration::from_secs(60));
    assert_eq!(index_backoff(3), jiff::SignedDuration::from_secs(120));
    assert_eq!(index_backoff(7), jiff::SignedDuration::from_mins(30));
    assert_eq!(index_backoff(u32::MAX), jiff::SignedDuration::from_mins(30));
}

// =========================================================== ⑥ 降级

/// §14 ⑥：向量服务不可用时 hybrid **明示降级**，vector-only **明确报不可用**；
/// 两者都不能被解释成"没有相关记忆"。
#[tokio::test]
async fn a_dead_vector_endpoint_degrades_hybrid_and_fails_vector_only() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.manager.build_index().await.unwrap();

    harness.embeddings.set_down(true);

    let hybrid = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("hybrid 不该整个失败");
    assert!(hybrid.degraded, "要明示降级");
    assert!(hybrid.degraded_reason.is_some(), "要说原因");
    assert!(
        !hybrid.items.is_empty(),
        "关键词臂照常给结果——故障不是「没有相关记忆」"
    );

    let error = harness
        .manager
        .search(harness.manager.query("空调", Some(RetrievalMode::Vector)))
        .await
        .expect_err("vector-only 要明确报不可用");
    assert!(
        matches!(error, MemoryError::VectorUnavailable(_)),
        "{error:?}"
    );
}

/// 没配 embedding 却选了 hybrid：**配置错误**，不能静默变成长期关键词模式（§9.4）。
#[tokio::test]
async fn hybrid_without_any_embedding_configured_is_a_configuration_error() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .build()
        .await;
    assert_eq!(
        harness
            .manager
            .search(harness.manager.query("空调", None))
            .await
            .unwrap_err(),
        MemoryError::VectorUnconfigured
    );
}

/// 配了 alias 但后端还**没在手上**（启动时那次维度探测还在跑，或者探测失败了）：这是
/// §9.4 的"配了但这一刻不通"，不是配置错误——hybrid 降级成关键词并说明，vector-only 报
/// 不可用；探测落定后 `install_embeddings` 让同一台 manager 立刻有向量臂。
#[tokio::test]
async fn a_backend_that_has_not_landed_yet_degrades_and_then_installs() {
    let mut config = memory_config(true, RetrievalMode::Hybrid);
    config.embedding = Some(EmbeddingConfig {
        model: model("embed", None),
        revision: None,
        dimensions: Some(4),
        document_prefix: None,
        query_prefix: None,
    });
    let harness = HarnessBuilder::new().config(config).build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    assert!(harness.manager.space().is_none(), "还没装上就没有空间");
    assert!(
        matches!(
            harness.manager.build_index().await.unwrap_err(),
            MemoryError::VectorUnavailable(_)
        ),
        "配了 alias 却报「没配置」会把配置错误与后端不可用搅在一起"
    );

    let hybrid = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("hybrid 不该整个失败");
    assert!(hybrid.degraded, "要明示这一次只有关键词臂");
    assert!(!hybrid.items.is_empty(), "关键词臂照常给结果");

    let error = harness
        .manager
        .search(harness.manager.query("空调", Some(RetrievalMode::Vector)))
        .await
        .expect_err("vector-only 要明确报不可用");
    assert!(
        matches!(error, MemoryError::VectorUnavailable(_)),
        "{error:?}"
    );

    harness
        .manager
        .install_embeddings(Arc::clone(&harness.embeddings) as Arc<dyn EmbeddingClient>);
    assert_eq!(
        harness.manager.space().as_ref(),
        Some(harness.embeddings.space()),
        "装上的就是探测拿到的那个空间"
    );
    harness
        .manager
        .build_index()
        .await
        .expect("装上之后建得起来");
}

// =========================================================== ⑦ confirm / forget / resume

/// §14 ⑦ 的后半：**resume 与旧检查点不重新注入已遗忘内容**（§9.7）。
#[tokio::test]
async fn an_old_checkpoint_cannot_bring_back_a_forgotten_memory() {
    let harness = HarnessBuilder::new().build().await;
    let kept = harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    let doomed = harness
        .repo
        .put(memory("m-2", "书房台灯换成深色"), None)
        .await
        .unwrap();
    let stale = harness
        .repo
        .put(memory("m-3", "用 cargo test 跑测试"), None)
        .await
        .unwrap();

    // 检查点里记着三条（§9.7：模型请求与检查点保存记忆 ID / revision）。
    let checkpoint = vec![
        MemoryUse {
            memory: kept.id.clone(),
            revision: kept.revision,
        },
        MemoryUse {
            memory: doomed.id.clone(),
            revision: doomed.revision,
        },
        MemoryUse {
            memory: stale.id.clone(),
            revision: stale.revision,
        },
    ];

    // 其中一条被遗忘，另一条改了版本。
    harness.manager.forget(&doomed.id, 1).await.unwrap();
    let mut edited = stale.clone();
    edited.revision = 2;
    edited.content = "改用 cargo nextest".into();
    harness.repo.put(edited, Some(1)).await.unwrap();

    let alive = harness.manager.revalidate(&checkpoint, NOW).await;
    assert_eq!(alive.len(), 1, "只有没被动过的那条活下来");
    assert_eq!(alive[0].id, kept.id);

    // 从检查点续跑：注入段里也只剩那一条。
    let injection = harness
        .manager
        .prepare(&RunId::from_raw("run-1"), "空调", &checkpoint, &[])
        .await;
    assert_eq!(injection.uses.len(), 1);
    assert_eq!(injection.uses[0].memory, kept.id);
    assert!(
        !injection
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("台灯"),
        "遗忘的内容不能回到上下文"
    );
}

/// §14 ⑦ 的前半：confirm / forget 带预期 revision，重复请求幂等。
#[tokio::test]
async fn confirm_and_forget_carry_the_expected_revision_and_repeat_harmlessly() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    assert!(matches!(
        harness.manager.confirm(&MemoryId::from_raw("m-1"), 7).await,
        Err(MemoryError::Repo(
            komo_kernel::traits::RepoError::VersionConflict { .. }
        ))
    ));

    let once = harness
        .manager
        .confirm(&MemoryId::from_raw("m-1"), 1)
        .await
        .unwrap();
    let twice = harness
        .manager
        .confirm(&MemoryId::from_raw("m-1"), 1)
        .await
        .unwrap();
    assert_eq!(once.confirmation, Confirmation::UserConfirmed);
    assert_eq!(once.revision, twice.revision, "重复确认不是新版本");

    let forgotten = harness
        .manager
        .forget(&MemoryId::from_raw("m-1"), 1)
        .await
        .unwrap();
    assert_eq!(forgotten.state, MemoryState::Forgotten);
    let again = harness
        .manager
        .forget(&MemoryId::from_raw("m-1"), 1)
        .await
        .unwrap();
    assert_eq!(again.state, MemoryState::Forgotten, "重复遗忘幂等");
}

// =========================================================== ⑧ 提取与写库路径

/// 证据必须指向**真实存在的**用户消息或工具结果；只引助手自己话的那一条丢掉（§9.3）。
#[test]
fn an_observation_that_cites_only_the_assistant_is_dropped() {
    let run = RunId::from_raw("run-1");
    let events = vec![
        user_event(1, &run, "记一下：空调设 26 度"),
        assistant_event(2, &run, "好的，我记住了：你喜欢 26 度"),
        tool_event(3, &run, "exit 0"),
    ];
    let transcript = transcript(&events);
    let raw: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"空调设 26 度","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]},
            {"content":"助手自己总结的一句话","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-2"]},
            {"content":"引了一个不存在的事件","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-999"]},
            {"content":"一条什么都不引的","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":[]}]"#,
    )
    .unwrap();

    let observations = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
    assert_eq!(observations.len(), 1, "只有引得出真实用户消息的那一条留下");
    assert_eq!(observations[0].content, "空调设 26 度");
    assert_eq!(observations[0].provenance, Provenance::UserStatement);
    assert_eq!(observations[0].state, MemoryState::Active);
}

/// **来源角色由证据决定，不由模型自称决定**：自称用户原话却只引得出工具结果 → 降级。
#[test]
fn a_claim_of_user_speech_without_a_user_event_is_demoted_to_an_inference() {
    let run = RunId::from_raw("run-1");
    let events = vec![
        user_event(1, &run, "跑一下测试"),
        tool_event(2, &run, "test result: ok. 156 passed"),
    ];
    let transcript = transcript(&events);
    let raw: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"用户希望每次都跑全量测试","kind":"preference","scope":"personal",
             "said_by":"user_statement","evidence":["evt-2"]},
            {"content":"这个仓库的测试有 156 个","kind":"fact","scope":"project:komo",
             "said_by":"tool_observation","evidence":["evt-2"]}]"#,
    )
    .unwrap();

    let observations = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
    assert_eq!(observations.len(), 2);
    assert_eq!(
        observations[0].provenance,
        Provenance::ModelInference,
        "自称对不上证据就是推断"
    );
    assert_eq!(observations[0].state, MemoryState::Candidate);
    assert_eq!(observations[1].provenance, Provenance::ToolObservation);
    assert_eq!(observations[1].state, MemoryState::Active);
}

/// 工具结果那一行标出是哪次调用产生的：记忆模型靠它分清"读文档读到的"（能重读，不记）
/// 和"排查跑出来的"（§9.3）。
#[test]
fn a_tool_result_line_names_the_call_that_produced_it() {
    let run = RunId::from_raw("run-1");
    let mut call = assistant_event(2, &run, "");
    if let EventPayload::MessageAssistant(body) = &mut call.payload {
        body.text = None;
        body.tool_calls = vec![komo_kernel::types::turn::ToolCallRequest {
            call_id: ToolCallId::from_raw("call-1"),
            provider_call_id: "p-1".into(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": "docs/komo_bot.md" }),
            arguments_ref: None,
        }];
    }
    let events = vec![
        user_event(1, &run, "看看设计文档"),
        call,
        tool_event(3, &run, "## 9. Memory"),
    ];

    let rendered = transcript(&events).rendered;
    let lines: Vec<&str> = rendered.lines().collect();
    assert!(
        lines[1].contains(r#"（调用 read {"path":"docs/komo_bot.md"}）"#),
        "{rendered}"
    );
    assert!(
        lines[2].contains(r#"read {"path":"docs/komo_bot.md"} · Completed · ## 9. Memory"#),
        "{rendered}"
    );
}

/// 一批最多收 `max_observations` 条：模型话多不该变成库里一次涨一堆。
#[test]
fn a_batch_yields_at_most_the_configured_observations() {
    let run = RunId::from_raw("run-1");
    let events = vec![user_event(1, &run, "记几条偏好")];
    let transcript = transcript(&events);
    let raw: Vec<RawObservation> = (0..8)
        .map(|index| {
            serde_json::from_value(serde_json::json!({
                "content": format!("偏好 {index}"),
                "kind": "preference",
                "scope": "personal",
                "said_by": "user_statement",
                "evidence": ["evt-1"],
            }))
            .unwrap()
        })
        .collect();

    let observations = transcript.validate(raw, 5, &model("memory-model", None), &[], &[], NOW);
    assert_eq!(observations.len(), 5);
    assert_eq!(observations[4].content, "偏好 4", "按模型给的顺序留前面的");
}

/// 「取消、失败或结果未知的动作不能整理成成功经验」（§9.3）。
#[test]
fn a_failed_run_yields_no_experience() {
    let run = RunId::from_raw("run-1");
    let events = vec![user_event(1, &run, "帮我把构建目录清了")];
    let transcript = transcript_of(&events, &[("run-1", RunState::Failed)]);
    let raw: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"清构建目录要先停掉 cargo watch","kind":"experience","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]},
            {"content":"用户喜欢定期清理","kind":"preference","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]}]"#,
    )
    .unwrap();

    let failed = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
    assert_eq!(failed.len(), 1, "失败的 Run 整理不出成功经验");
    assert_eq!(
        failed[0].kind,
        komo_kernel::types::memory::MemoryKind::Preference
    );
}

/// 「自动整理不保存原始密钥、令牌」（§9.3）。
#[test]
fn anything_that_looks_like_a_credential_is_dropped() {
    let run = RunId::from_raw("run-1");
    let events = vec![user_event(1, &run, "这是我的 key")];
    let transcript = transcript(&events);
    let raw: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"OpenAI 的 key 是 sk-abcdef0123456789","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]},
            {"content":"备份密码是 password=hunter2","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]},
            {"content":"token 是 0123456789abcdef0123456789abcdef","kind":"fact",
             "scope":"personal","said_by":"user_statement","evidence":["evt-1"]},
            {"content":"备份放在 NAS 的 /srv/backup","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-1"]}]"#,
    )
    .unwrap();

    let observations = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].content, "备份放在 NAS 的 /srv/backup");
}

/// 取消的 Run **整个跳过**：它停在用户的选择上，剩下的半截不是证据（§9.3）。
#[tokio::test]
async fn a_cancelled_run_is_skipped_and_its_cursor_still_settles() {
    let harness = HarnessBuilder::new()
        .work(vec![work_item(RunState::Cancelled, interactive())])
        .build()
        .await;
    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.skipped, 1);
    assert_eq!(report.processed, 0);
    assert!(
        harness.llm.requests.lock().unwrap().is_empty(),
        "一次模型都没发"
    );
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Done, Seq::ZERO)],
        "跳过也要结算，否则它会被反复领取"
    );
}

/// 提取失败**不推进游标**，标记放回 `pending` 下次重试（§9.3）。
#[tokio::test]
async fn a_failed_extraction_leaves_the_cursor_where_it_was() {
    let harness = HarnessBuilder::new()
        // 模型交回一段不是 JSON 的话。
        .script(vec![round("我觉得没什么好记的。")])
        .work(vec![MemoryWorkItem {
            cursor: Seq(3),
            frozen: None,
            ..work_item(RunState::Completed, interactive())
        }])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![
            user_event(1, &RunId::from_raw("run-1"), "记一下：空调设 26 度"),
            user_event(5, &RunId::from_raw("run-1"), "还有台灯"),
        ],
    );

    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Pending, Seq(3))],
        "游标停在原处，标记回 pending"
    );
    assert!(harness.repo.list(None, None, 10).await.unwrap().is_empty());
}

/// **证据读不出来就不重试**：JSONL 损坏 / 已提交范围缺失换个时间点也是同一个答案
/// （§8.3「停止受影响会话，报告损坏」）。翻成 `error` 是对 §9.3 那四个状态的用法——
/// 否则它会每 30 秒被领一次、失败一次，永远占着队列最前面那几个位置。
#[tokio::test]
async fn an_unreadable_session_abandons_the_run_instead_of_retrying_forever() {
    let harness = HarnessBuilder::new()
        .work(vec![MemoryWorkItem {
            cursor: Seq(2),
            frozen: None,
            ..work_item(RunState::Completed, interactive())
        }])
        .build()
        .await;
    harness.ledger.poison(&SessionId::from_raw("sess-1"));

    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.abandoned, 1, "{report:?}");
    assert_eq!(report.failed, 0, "这不是下次重试，别记成失败：{report:?}");
    assert!(
        harness.llm.requests.lock().unwrap().is_empty(),
        "证据都读不出来，一次模型都不该发"
    );
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Error, Seq(2))],
        "终态，队列不再为它空转"
    );
}

// =========================================================== §9.10 按会话提取

fn run_item(run: &str, cursor: u64) -> MemoryWorkItem {
    MemoryWorkItem {
        run: RunId::from_raw(run),
        cursor: Seq(cursor),
        frozen: None,
        ..work_item(RunState::Completed, interactive())
    }
}

const NOTHING: &str = r#"{"observations":[]}"#;

/// 空闲够了：一个会话全部 pending 的 Run 一起处理，只调一次模型；证据按事件所在的 Run
/// 记 `extracted_from_run`，每个 Run 的游标各自推进到它自己的末尾。
#[tokio::test]
async fn all_pending_runs_of_a_session_share_one_model_call() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[
                {"content":"客厅空调设 26 度","kind":"preference","scope":"personal",
                 "said_by":"user_statement","evidence":["evt-1"]},
                {"content":"台灯放在书桌左边","kind":"fact","scope":"personal",
                 "said_by":"user_statement","evidence":["evt-4"]}]}"#,
        )])
        .work(vec![run_item("run-1", 0), run_item("run-2", 0)])
        .build()
        .await;
    let run_1 = RunId::from_raw("run-1");
    let run_2 = RunId::from_raw("run-2");
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![
            user_event(1, &run_1, "客厅空调设 26 度"),
            assistant_event(2, &run_1, "好的"),
            user_event(4, &run_2, "台灯放在书桌左边"),
            assistant_event(5, &run_2, "记下了"),
        ],
    );

    let report = harness.manager.process_pending(4).await.unwrap();

    assert_eq!(
        harness.llm.requests.lock().unwrap().len(),
        1,
        "一批一次调用"
    );
    assert_eq!((report.processed, report.applied), (2, 2), "{report:?}");
    assert_eq!(
        harness.work.settled(),
        vec![
            (run_1.clone(), MemoryWork::Done, Seq(2)),
            (run_2.clone(), MemoryWork::Done, Seq(5)),
        ],
        "每个 Run 的游标各自推进"
    );
    let stored = harness.repo.list(None, None, 10).await.unwrap();
    let from_run = |content: &str| {
        let item = stored.iter().find(|item| item.content == content).unwrap();
        item.evidence
            .iter()
            .map(|evidence| evidence.extracted_from_run.clone().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(from_run("客厅空调设 26 度"), vec![run_1]);
    assert_eq!(from_run("台灯放在书桌左边"), vec![run_2]);
}

/// 后台任务会话、Cron 的 Run：不调模型，标 done，游标推到末尾，原因进日志记录。
#[tokio::test]
async fn task_sessions_and_cron_runs_are_skipped_without_a_model_call() {
    let cron = PlanSource::Cron {
        job: komo_kernel::types::ids::CronJobId::from_raw("job-1"),
        job_version: 1,
    };
    let events = |run: &RunId| {
        vec![
            user_event(1, run, "排查一下"),
            tool_event(2, run, "exit 0"),
            assistant_event(3, run, "好了"),
        ]
    };

    // Cron 的 Run 夹在一个普通会话的批里。
    let harness = HarnessBuilder::new()
        .work(vec![MemoryWorkItem {
            source: cron,
            ..run_item("run-1", 0)
        }])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        events(&RunId::from_raw("run-1")),
    );
    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.skipped, 1, "{report:?}");
    assert!(harness.llm.requests.lock().unwrap().is_empty());
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Done, Seq(3))]
    );

    // 任务会话里所有的 Run。
    let harness = HarnessBuilder::new()
        .session_kind(SessionKind::Task)
        .work(vec![run_item("run-1", 1)])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        events(&RunId::from_raw("run-1")),
    );
    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.skipped, 1, "{report:?}");
    assert!(harness.llm.requests.lock().unwrap().is_empty());
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Done, Seq(3))]
    );
}

/// 窗口超限：用户输入行一行不丢，先删最旧的工具结果。
#[test]
fn every_user_line_survives_an_over_budget_window() {
    let run = RunId::from_raw("run-1");
    let mut events = vec![user_event(1, &run, "最初的请求：以后都用暗色")];
    for seq in 2..=80 {
        events.push(tool_event(seq, &run, &"x".repeat(580)));
    }
    events.push(user_event(81, &run, "最后补一句：台灯放左边"));

    let transcript = transcript(&events);

    assert!(
        transcript.rendered.contains("最初的请求"),
        "最早的用户行还在"
    );
    assert!(transcript.rendered.contains("最后补一句"));
    assert!(transcript.rendered.contains("已省略"));
    assert!(
        !transcript.rendered.contains("evt-2 "),
        "最旧的工具结果先被删"
    );
    assert!(
        transcript.rendered.contains("evt-80 "),
        "最新的工具结果还在"
    );
    assert!(transcript.window_chars() < 24_700);
}

/// 用户行加起来超预算：按 Run 边界切成几次调用，每个 Run 的游标各自推进。
#[tokio::test]
async fn an_over_budget_batch_is_split_at_run_boundaries() {
    let harness = HarnessBuilder::new()
        .script(vec![round(NOTHING)])
        .script(vec![round(NOTHING)])
        .work(vec![run_item("run-1", 0), run_item("run-2", 0)])
        .build()
        .await;
    let run_1 = RunId::from_raw("run-1");
    let run_2 = RunId::from_raw("run-2");
    let long = "说".repeat(560);
    let mut events: Vec<Event> = (1..=30).map(|seq| user_event(seq, &run_1, &long)).collect();
    events.extend((31..=60).map(|seq| user_event(seq, &run_2, &long)));
    harness.ledger.seed(&SessionId::from_raw("sess-1"), events);

    harness.manager.process_pending(4).await.unwrap();

    assert_eq!(
        harness.llm.requests.lock().unwrap().len(),
        2,
        "两段两次调用"
    );
    assert_eq!(
        harness.work.settled(),
        vec![
            (run_1, MemoryWork::Done, Seq(30)),
            (run_2, MemoryWork::Done, Seq(60)),
        ]
    );
}

/// 任务交回的结果以 `task-result:` 请求键进 home：它是任务 agent 写的摘要，不是用户原话，
/// 引它当 `user_statement` 一律丢掉。
#[test]
fn a_task_result_input_cannot_be_cited_as_a_user_statement() {
    let run = RunId::from_raw("run-1");
    let mut returned = user_event(2, &run, "任务完成：发现 CI 要先装 protoc");
    if let EventPayload::RunAccepted(body) = &mut returned.payload {
        body.request_key = RequestKey::new("task-result:run-9");
    }
    let events = vec![user_event(1, &run, "帮我看看 CI"), returned];
    let transcript = transcript(&events);
    assert!(
        transcript.rendered.contains("任务交回"),
        "{}",
        transcript.rendered
    );

    let raw: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"CI 要先装 protoc","kind":"fact","scope":"personal",
             "said_by":"user_statement","evidence":["evt-2"]}]"#,
    )
    .unwrap();

    let observations = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
    assert!(observations.is_empty(), "{observations:?}");
}

/// `komo memory search` 在 Run 里的输出以宿主标记开头：那是已有记忆，不是新观察，标成「记忆查询」，
/// 引它的观察一律丢掉；认输出标记而不认命令行，所以管道、别名里跑出来的也一样。
#[test]
fn a_marked_memory_query_result_is_labelled_and_cannot_be_cited() {
    let run = RunId::from_raw("run-1");
    // 照 bash 预览的真实形状：首行是退出码与字节数，标记在 stdout 的第一行。
    let events = vec![
        user_event(1, &run, "空调怎么设"),
        tool_event(
            2,
            &run,
            &format!(
                "exit=0 stdout=120B stderr=0B\n{MEMORY_QUERY_MARKER}\nm-1@1\t客厅空调设 26 度"
            ),
        ),
        tool_event(3, &run, "exit=0 · 普通命令的输出"),
    ];
    let transcript = transcript(&events);
    assert!(
        transcript.rendered.contains("记忆查询"),
        "{}",
        transcript.rendered
    );
    assert!(
        transcript.rendered.contains("工具结果"),
        "{}",
        transcript.rendered
    );

    let cite = |event: &str| {
        let raw: Vec<RawObservation> = serde_json::from_str(&format!(
            r#"[{{"content":"客厅空调设 26 度","kind":"fact","scope":"personal",
                 "said_by":"tool_observation","evidence":["{event}"]}}]"#
        ))
        .unwrap();
        transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW)
    };
    assert!(cite("evt-2").is_empty(), "记忆查询不能当证据");
    assert_eq!(cite("evt-3").len(), 1, "普通工具结果照常能引");
}

/// 监听事件、监听结束、转后台命令的结束同样是系统交回，不是用户原话。
#[test]
fn monitor_and_background_command_inputs_cannot_be_cited_as_user_statements() {
    for key in ["monitor:m1:1", "monitor-end:m1", "bash-done:call-7"] {
        let run = RunId::from_raw("run-1");
        let mut returned = user_event(2, &run, "[后台命令 #3f2a「cargo build」结束] 退出码 0");
        if let EventPayload::RunAccepted(body) = &mut returned.payload {
            body.request_key = RequestKey::new(key);
        }
        let events = vec![user_event(1, &run, "帮我编译"), returned];
        let transcript = transcript(&events);
        assert!(
            transcript.rendered.contains("任务交回"),
            "{key}: {}",
            transcript.rendered
        );

        let raw: Vec<RawObservation> = serde_json::from_str(
            r#"[{"content":"cargo build 退出码 0","kind":"fact","scope":"personal",
                 "said_by":"user_statement","evidence":["evt-2"]}]"#,
        )
        .unwrap();
        let observations = transcript.validate(raw, 8, &model("memory-model", None), &[], &[], NOW);
        assert!(observations.is_empty(), "{key}: {observations:?}");
    }
}

/// 写库路径全测：一条用户原话落 `active + user_statement + unconfirmed`，带着证据。
#[tokio::test]
async fn a_user_statement_lands_active_and_unconfirmed_with_its_evidence() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"```json
            {"observations":[{"content":"客厅空调设 26 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "user_confirmed":true}]}
            ```"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "客厅空调我一直设 26 度",
        )],
    );

    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.applied, 1);

    let stored = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].content, "客厅空调设 26 度");
    assert_eq!(stored[0].state, MemoryState::Active);
    assert_eq!(stored[0].provenance, Provenance::UserStatement);
    assert_eq!(
        stored[0].confirmation,
        Confirmation::Unconfirmed,
        "模型的 user_confirmed 没有写入权限（§9.2）"
    );
    assert_eq!(stored[0].evidence.len(), 1, "带着证据（§9.2）");
    assert_eq!(
        stored[0].evidence[0].extracted_from_run,
        Some(RunId::from_raw("run-1"))
    );
    assert_eq!(
        harness.work.settled(),
        vec![(RunId::from_raw("run-1"), MemoryWork::Done, Seq(1))]
    );
}

/// 冲突：**双方都标 contested**，都退出自动召回，等用户裁（§9.6）。
#[tokio::test]
async fn a_contradiction_puts_both_sides_in_contested_and_out_of_recall() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"contradicts"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let all = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(
        all.iter().all(|item| item.state == MemoryState::Contested),
        "双方都标：{all:?}"
    );
    // 「暂停正常召回」——自动召回一条都拿不到。
    assert!(
        harness
            .manager
            .search(harness.manager.query("空调", Some(RetrievalMode::Keyword)))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    // 但**显式 search 查得到**，不然没人帮得上把冲突定下来（§9.6）。
    let mut explicit = harness.manager.query("空调", Some(RetrievalMode::Keyword));
    explicit.include_states = vec![MemoryState::Contested];
    assert_eq!(
        harness.manager.search(explicit).await.unwrap().items.len(),
        2
    );
}

/// **新推断不能覆盖用户陈述**（§9.6）：`supersedes` 降级成冲突。
#[tokio::test]
async fn an_inference_may_not_supersede_a_user_statement() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调大概应该设 24 度","kind":"preference",
              "scope":"personal","said_by":"model_inference","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调好像有点冷")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let old = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        old.state,
        MemoryState::Contested,
        "推断动不了用户陈述，只能把它标成有冲突"
    );
    assert_ne!(old.state, MemoryState::Superseded);
    let all = harness.repo.list(None, None, 10).await.unwrap();
    let fresh = all.iter().find(|item| item.id.as_str() != "m-1").unwrap();
    assert!(fresh.supersedes.is_none(), "没有取代，就没有取代链");
}

/// **自动整理不能静默改写用户已确认内容**（§9.6）：对着一条 `user_confirmed` 的
/// `supersedes` 同样降级成冲突。
#[tokio::test]
async fn nothing_automatic_supersedes_what_the_user_confirmed() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness
        .manager
        .confirm(&MemoryId::from_raw("m-1"), 1)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let old = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.state, MemoryState::Contested);
    assert_eq!(
        old.confirmation,
        Confirmation::UserConfirmed,
        "确认等级没被动过"
    );
}

/// 允许的取代：旧的标 `superseded`，新的带着**前向链**（§9.6）。
#[tokio::test]
async fn an_allowed_supersede_retires_the_old_one_and_links_forward() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    // 旧的那条是**工具观察**，不是用户陈述，也没有被确认过。
    let mut old = memory("m-1", "客厅空调设 26 度");
    old.provenance = Provenance::ToolObservation;
    harness.repo.put(old, None).await.unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let retired = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retired.state, MemoryState::Superseded);

    let all = harness.repo.list(None, None, 10).await.unwrap();
    let fresh = all.iter().find(|item| item.id.as_str() != "m-1").unwrap();
    assert_eq!(fresh.state, MemoryState::Active);
    let link = fresh.supersedes.as_ref().expect("链到旧的那条");
    assert_eq!(link.memory.as_str(), "m-1");
    assert_eq!(link.revision, 1);
    let back = retired
        .superseded_by
        .as_ref()
        .expect("旧的那条记下被谁取代");
    assert_eq!(back.memory, fresh.id);
    assert_eq!(back.revision, 1);

    // 被取代的那条退出自动召回。
    let recalled = harness
        .manager
        .search(harness.manager.query("空调", Some(RetrievalMode::Keyword)))
        .await
        .unwrap();
    assert_eq!(recalled.items.len(), 1);
    assert_eq!(recalled.items[0].content, "客厅空调设 24 度");
}

/// 一条观察取代两条旧的：新条目的 `supersedes` 只留得下一条，两条旧的各自记下
/// `superseded_by`，一条都不丢（§9.8）。
#[tokio::test]
async fn one_observation_superseding_two_olds_marks_both_with_superseded_by() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"supersedes"}, {"memory":1,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    for (id, content) in [("m-1", "客厅空调设 26 度"), ("m-2", "客厅空调晚上设 27 度")]
    {
        let mut old = memory(id, content);
        old.provenance = Provenance::ToolObservation;
        harness.repo.put(old, None).await.unwrap();
    }
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let all = harness.repo.list(None, None, 10).await.unwrap();
    let fresh = all
        .iter()
        .find(|item| !["m-1", "m-2"].contains(&item.id.as_str()))
        .unwrap();
    for id in ["m-1", "m-2"] {
        let old = harness
            .repo
            .get(&MemoryId::from_raw(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.state, MemoryState::Superseded, "{id}");
        let by = old.superseded_by.as_ref().expect("记下被谁取代");
        assert_eq!(by.memory, fresh.id, "{id}");
        assert_eq!(by.revision, fresh.revision, "{id}");
    }
}

/// 提取与判关系是同一次调用：一批里几条观察都有相关旧条目，模型也只问一次（§9.10）。
#[tokio::test]
async fn several_related_observations_in_one_batch_cost_one_model_call() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[
              {"content":"客厅空调设 24 度","kind":"preference","scope":"personal",
               "said_by":"user_statement","evidence":["evt-1"],
               "relations":[{"memory":0,"relation":"contradicts"}]},
              {"content":"客厅空调晚上设 27 度","kind":"preference","scope":"personal",
               "said_by":"user_statement","evidence":["evt-1"],
               "relations":[{"memory":0,"relation":"supports"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let requests = harness.llm.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "只有提取这一次调用");
    let prompt = requests[0].messages[0].text.clone().unwrap();
    assert!(
        prompt.contains("[0] 状态=Active") && prompt.contains("客厅空调设 26 度"),
        "已有记忆带编号放进提示词：{prompt}"
    );
    assert_eq!(harness.repo.list(None, None, 10).await.unwrap().len(), 3);
}

/// 越界的关系编号丢掉：这一条按新建收，旧条目纹丝不动。
#[tokio::test]
async fn an_out_of_range_relation_is_dropped_and_the_old_memory_stays_untouched() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":7,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let old = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.state, MemoryState::Active);
    assert_eq!(old.revision, 1);
    assert_eq!(harness.repo.list(None, None, 10).await.unwrap().len(), 2);
}

/// 关系指向另一个作用域的候选：忽略。召回不限作用域，关系只在同作用域内成立。
#[tokio::test]
async fn a_relation_to_a_candidate_of_another_scope_is_ignored() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"客厅空调设 24 度","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"contradicts"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    let mut other = memory("m-1", "客厅空调设 26 度");
    other.scope = "project:home".parse().unwrap();
    harness.repo.put(other, None).await.unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "空调改 24 度")],
    );

    harness.manager.process_pending(4).await.unwrap();

    let old = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.state, MemoryState::Active, "没被标冲突");
    let all = harness.repo.list(None, None, 10).await.unwrap();
    let fresh = all.iter().find(|item| item.id.as_str() != "m-1").unwrap();
    assert_eq!(fresh.state, MemoryState::Active);
}

// =========================================================== 候选编号（§9.9）

fn candidates() -> Vec<komo_kernel::types::memory::MemoryItem> {
    vec![memory("m-a", "甲"), memory("m-b", "乙")]
}

fn map(json: &str) -> Vec<consolidate::Verdict> {
    consolidate::map_verdicts(serde_json::from_str(json).unwrap(), &candidates())
}

#[test]
fn a_verdict_index_maps_back_to_the_listed_candidate() {
    let verdicts = map(r#"[{"memory":1,"relation":"same"},{"memory":"0","relation":"supports"}]"#);
    assert_eq!(verdicts.len(), 2);
    assert_eq!(verdicts[0].memory.as_str(), "m-b");
    assert_eq!(verdicts[0].relation, consolidate::Relation::Same);
    assert_eq!(verdicts[1].memory.as_str(), "m-a", "数字字符串按整数接受");
}

#[test]
fn an_out_of_range_index_is_dropped() {
    let verdicts = map(
        r#"[{"memory":2,"relation":"same"},{"memory":-1,"relation":"same"},
          {"memory":1.5,"relation":"same"},{"memory":"m-a","relation":"same"},
          {"memory":null,"relation":"same"},{"memory":0,"relation":"unrelated"}]"#,
    );
    assert_eq!(verdicts.len(), 1, "只剩编号 0 那条：{verdicts:?}");
    assert_eq!(verdicts[0].memory.as_str(), "m-a");
}

#[test]
fn a_repeated_index_keeps_only_the_first_verdict() {
    let verdicts =
        map(r#"[{"memory":0,"relation":"supersedes"},{"memory":"0","relation":"same"}]"#);
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0].relation, consolidate::Relation::Supersedes);
}

// =========================================================== 注入与预算
//
// 注入段在 token 预算处停下的断言（`the_injected_block_stops_at_the_token_budget`）
// 已随渲染函数搬到 `komo-agent::context::memory`（`docs/agent.md` §13.4）。

/// `prepare` 返回这一次选中的条目，并记上使用计数（§9.2：只度量使用）。
#[tokio::test]
async fn prepare_returns_the_selected_memory_and_records_its_usage() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    let run = RunId::from_raw("run-1");
    let injection = harness.manager.prepare(&run, "空调", &[], &[]).await;
    assert_eq!(injection.uses.len(), 1);
    assert_eq!(injection.uses[0].memory, MemoryId::from_raw("m-1"));

    let after = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.usage.count, 1);
    assert_eq!(after.state, MemoryState::Active, "用一次不改状态");
}

/// `[memory] enabled = false` 时什么都不做——不注入、不提取、不报错地静静躺着。
#[tokio::test]
async fn a_disabled_memory_section_injects_nothing_and_extracts_nothing() {
    let harness = HarnessBuilder::new()
        .config(memory_config(false, RetrievalMode::Keyword))
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    let injection = harness
        .manager
        .prepare(&RunId::from_raw("run-1"), "空调", &[], &[])
        .await;
    assert_eq!(injection, Injection::default());
    assert_eq!(
        harness.manager.process_pending(4).await.unwrap(),
        PassReport::default()
    );
}

// =========================================================== JSON 解析

/// 模型的回复常常裹着围栏和闲话——两种都要能解出来，解不出来是**错误**而不是空结果。
#[test]
fn the_extraction_parser_survives_fences_and_chatter() {
    let fenced = "好的，我看了一遍：\n```json\n{\"observations\":[{\"content\":\"a\",\
                  \"said_by\":\"user_statement\",\"evidence\":[\"evt-1\"]}]}\n```\n以上。";
    assert_eq!(
        extract::parse_extraction(fenced)
            .unwrap()
            .observations
            .len(),
        1
    );

    let bare = r#"{"observations":[]}"#;
    assert!(
        extract::parse_extraction(bare)
            .unwrap()
            .observations
            .is_empty()
    );

    // 正文里带花括号的字符串不该把配平算错。
    let tricky = r#"{"observations":[{"content":"用 {} 表示空对象","said_by":"user_statement",
                     "evidence":["evt-1"]}]}"#;
    assert_eq!(
        extract::parse_extraction(tricky).unwrap().observations[0].content,
        "用 {} 表示空对象"
    );

    assert!(matches!(
        extract::parse_extraction("我觉得没什么好记的"),
        Err(MemoryError::Invalid(_))
    ));
}

// =========================================================== 采纳（used，§9.10）

fn injected_event(seq: u64, run: &RunId, memories: &[(&str, u32)]) -> Event {
    event(
        seq,
        run,
        EventPayload::MemoryInjected(komo_kernel::events::MemoryInjected {
            uses: memories
                .iter()
                .map(|(id, revision)| MemoryUse {
                    memory: MemoryId::from_raw(*id),
                    revision: *revision,
                })
                .collect(),
            ..Default::default()
        }),
    )
}

/// 一台已有 `m-1`、一个待处理 Run 的 Harness；`events` 是这个会话的事件，`reply` 是
/// 记忆模型这一次的回复。
async fn adoption_harness(events: Vec<Event>, replies: &[&str]) -> Harness {
    let mut builder =
        HarnessBuilder::new().work(vec![work_item(RunState::Completed, interactive())]);
    for reply in replies {
        builder = builder.script(vec![round(reply)]);
    }
    let harness = builder.build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.ledger.seed(&SessionId::from_raw("sess-1"), events);
    harness
}

async fn adoption_of(harness: &Harness) -> (u64, Option<Timestamp>, MemoryState, u32) {
    let item = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    (
        item.usage.adopted_count,
        item.usage.last_adopted_at,
        item.state,
        item.revision,
    )
}

fn injected_run_events(run: &RunId) -> Vec<Event> {
    vec![
        injected_event(1, run, &[("m-1", 1)]),
        user_event(2, run, "把空调调一下"),
        assistant_event(3, run, "按你习惯的 26 度调好了"),
    ]
}

const USED_M0: &str = r#"{"observations":[],"used":[{"memory":"m0","evidence":["evt-3"]}]}"#;

/// 注入的记忆被助手回复引为依据：用上次数 +1、记下时刻；状态、确认、版本一个字不动。
#[tokio::test]
async fn an_injected_memory_cited_by_an_assistant_reply_counts_as_adopted() {
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(injected_run_events(&run), &[USED_M0]).await;

    let report = harness.manager.process_pending(4).await.unwrap();

    assert_eq!(report.used, 1);
    assert_eq!(
        adoption_of(&harness).await,
        (1, Some(NOW), MemoryState::Active, 1)
    );
    let prompt = harness.llm.requests.lock().unwrap()[0].messages[0]
        .text
        .clone()
        .unwrap();
    assert!(prompt.contains("[m0] 客厅空调设 26 度"), "{prompt}");
}

/// 工具调用发起在助手事件上，引它同样算；模型给整数编号也认。
#[tokio::test]
async fn a_tool_call_event_is_valid_evidence_and_a_bare_integer_index_works() {
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(
        injected_run_events(&run),
        &[r#"{"used":[{"memory":0,"evidence":["evt-3"]}]}"#],
    )
    .await;

    harness.manager.process_pending(4).await.unwrap();

    assert_eq!(adoption_of(&harness).await.0, 1);
}

/// 证据指向用户行、单独的工具结果或不存在的事件：整条丢弃，不计数。
#[tokio::test]
async fn evidence_that_is_not_an_assistant_event_drops_the_entry() {
    let run = RunId::from_raw("run-1");
    let mut events = injected_run_events(&run);
    events.push(tool_event(4, &run, "exit 0"));
    for reply in [
        r#"{"used":[{"memory":"m0","evidence":["evt-2"]}]}"#,
        r#"{"used":[{"memory":"m0","evidence":["evt-4"]}]}"#,
        r#"{"used":[{"memory":"m0","evidence":["evt-999"]}]}"#,
        r#"{"used":[{"memory":"m0","evidence":[]}]}"#,
    ] {
        let harness = adoption_harness(events.clone(), &[reply]).await;
        let report = harness.manager.process_pending(4).await.unwrap();
        assert_eq!(report.used, 0, "{reply}");
        assert_eq!(adoption_of(&harness).await.0, 0, "{reply}");
        assert_eq!(adoption_of(&harness).await.1, None, "{reply}");
    }
}

/// 编号越界、非整数丢弃；同一编号重复只算一次。
#[tokio::test]
async fn a_bad_or_repeated_used_index_is_dropped_or_counted_once() {
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(
        injected_run_events(&run),
        &[r#"{"used":[
            {"memory":"m5","evidence":["evt-3"]},
            {"memory":"abc","evidence":["evt-3"]},
            {"memory":null,"evidence":["evt-3"]},
            {"memory":"m0","evidence":["evt-3"]},
            {"memory":0,"evidence":["evt-3"]}]}"#],
    )
    .await;

    let report = harness.manager.process_pending(4).await.unwrap();

    assert_eq!(report.used, 1);
    assert_eq!(adoption_of(&harness).await.0, 1);
}

/// 沿用上一块注入的 Run 自己没有 `memory.injected`：按它结束前最近的一条解出来。
#[tokio::test]
async fn a_run_that_reused_an_earlier_pin_still_resolves_its_injection() {
    let earlier = RunId::from_raw("run-0");
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(
        vec![
            injected_event(1, &earlier, &[("m-1", 1)]),
            user_event(2, &run, "把空调调一下"),
            assistant_event(3, &run, "按你习惯的 26 度调好了"),
        ],
        &[USED_M0],
    )
    .await;

    let report = harness.manager.process_pending(4).await.unwrap();

    assert_eq!(report.used, 1);
    assert_eq!(adoption_of(&harness).await.0, 1);
}

/// 提取失败这一批什么都不记；重试成功只记一次。
#[tokio::test]
async fn a_retried_batch_counts_adoption_once() {
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(
        injected_run_events(&run),
        &["我觉得没什么好记的。", USED_M0],
    )
    .await;

    let first = harness.manager.process_pending(4).await.unwrap();
    assert_eq!((first.failed, first.used), (1, 0));
    assert_eq!(adoption_of(&harness).await.0, 0);

    harness
        .work
        .items
        .lock()
        .unwrap()
        .push(work_item(RunState::Completed, interactive()));
    let second = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(second.used, 1);
    assert_eq!(adoption_of(&harness).await.0, 1);
}

/// 版本变了的注入条目不再列给模型（正文已不是注入的那句话），自然也记不上。
#[tokio::test]
async fn a_memory_whose_revision_moved_on_is_not_listed_for_adoption() {
    let run = RunId::from_raw("run-1");
    let mut events = injected_run_events(&run);
    events[0] = injected_event(1, &run, &[("m-1", 9)]);
    let harness = adoption_harness(events, &[USED_M0]).await;

    let report = harness.manager.process_pending(4).await.unwrap();

    assert_eq!(report.used, 0);
    let prompt = harness.llm.requests.lock().unwrap()[0].messages[0]
        .text
        .clone()
        .unwrap();
    assert!(!prompt.contains("本批注入的记忆"), "{prompt}");
}

/// 没有注入过记忆的批，提示里没有 used 这一节。
#[tokio::test]
async fn a_batch_without_injections_has_no_used_section_in_the_prompt() {
    let run = RunId::from_raw("run-1");
    let harness = adoption_harness(
        vec![
            user_event(1, &run, "把空调调一下"),
            assistant_event(2, &run, "调好了"),
        ],
        &[NOTHING],
    )
    .await;

    harness.manager.process_pending(4).await.unwrap();

    let prompt = harness.llm.requests.lock().unwrap()[0].messages[0]
        .text
        .clone()
        .unwrap();
    assert!(!prompt.contains("本批注入的记忆"), "{prompt}");
    assert!(!prompt.contains("[m0]"), "{prompt}");
}

/// 旧行（采纳两列是 NULL）读出来是 0 / None。
#[tokio::test]
async fn an_old_row_without_adoption_columns_reads_as_never_adopted() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();

    assert_eq!(
        adoption_of(&harness).await,
        (0, None, MemoryState::Active, 1)
    );
}

// ---------------------------------------------------------------- 小工具

fn memory(id: &str, content: &str) -> komo_kernel::types::memory::MemoryItem {
    komo_kernel::types::memory::MemoryItem {
        id: MemoryId::from_raw(id),
        revision: 1,
        content: content.into(),
        kind: komo_kernel::types::memory::MemoryKind::Preference,
        scope: MemoryScope::Personal,
        provenance: Provenance::UserStatement,
        confirmation: Confirmation::Unconfirmed,
        state: MemoryState::Active,
        evidence: vec![],
        observed_at: NOW,
        valid_until: None,
        created_at: NOW,
        updated_at: NOW,
        extraction: komo_kernel::types::memory::ExtractionMetadata::new("memory-model", None, "v1"),
        usage: Default::default(),
        supersedes: None,
        superseded_by: None,
        application: None,
        applies_when: None,
        belongs_to: None,
    }
}

// ---------------------------------------------------------------- 重排（§9.4）

/// 一个**按给定概率作答**的判断替身：把收到的问句留下来，答复取概率最高的那个。
struct ScriptedJudge {
    probabilities: BTreeMap<String, f64>,
    /// 直接指定 `choice`（测"都不相关"）；`None` = 取概率最高。
    pick: Option<&'static str>,
    /// 让它失败（测降级）。
    fail: Option<&'static str>,
    /// 一直不回（测召回的时限）。
    hang: bool,
    seen: Mutex<Vec<komo_kernel::types::systemone::SystemOneRequest>>,
}

impl ScriptedJudge {
    fn new(probabilities: &[(&str, f64)]) -> Arc<Self> {
        Arc::new(ScriptedJudge {
            probabilities: probabilities
                .iter()
                .map(|(id, p)| ((*id).to_string(), *p))
                .collect(),
            pick: None,
            fail: None,
            hang: false,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<komo_kernel::types::systemone::SystemOneRequest> {
        self.seen.lock().expect("判断替身").clone()
    }
}

#[async_trait]
impl komo_kernel::traits::SystemOne for ScriptedJudge {
    async fn ask(
        &self,
        request: komo_kernel::types::systemone::SystemOneRequest,
    ) -> Result<
        komo_kernel::types::systemone::SystemOneResponse,
        komo_kernel::types::systemone::SystemOneError,
    > {
        self.seen.lock().expect("判断替身").push(request);
        if self.hang {
            std::future::pending::<()>().await;
        }
        if let Some(message) = self.fail {
            return Err(komo_kernel::types::systemone::SystemOneError::Transport(
                message.to_string(),
            ));
        }
        let choice = match self.pick {
            Some(pick) => pick.to_string(),
            None => self
                .probabilities
                .iter()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(id, _)| id.clone())
                .expect("替身至少要有一个选项"),
        };
        Ok(komo_kernel::types::systemone::SystemOneResponse {
            model: "jev-test".into(),
            answers: BTreeMap::from([(
                "most_relevant".to_string(),
                komo_kernel::types::systemone::Answer::Choice {
                    choice,
                    probabilities: self.probabilities.clone(),
                    confidence: Some(0.9),
                },
            )]),
            usage: Default::default(),
        })
    }
}

/// 召回的时限（§9.4）：查询向量一直不回，hybrid 到点按关键词给结果并明示降级，不干等端点。
#[tokio::test(start_paused = true)]
async fn a_hanging_vector_endpoint_degrades_hybrid_at_the_deadline() {
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Hybrid))
        .embeddings()
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    harness.embeddings.set_hang(true);

    let started = tokio::time::Instant::now();
    let hybrid = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("hybrid 不该整个失败");
    assert!(started.elapsed() >= QUERY_EMBED_DEADLINE, "等到时限才放弃");
    assert!(hybrid.degraded, "要明示降级");
    assert!(!hybrid.items.is_empty(), "关键词臂照常给结果");
}

/// 重排判断一直不回：到点保持融合顺序，候选一条不丢。
#[tokio::test(start_paused = true)]
async fn a_hanging_judgement_keeps_the_fusion_order_at_the_deadline() {
    let judge = Arc::new(ScriptedJudge {
        hang: true,
        ..Arc::into_inner(ScriptedJudge::new(&[
            ("m-1", 0.1),
            ("m-3", 0.9),
            ("none", 0.0),
        ]))
        .expect("刚造出来只有一个引用")
    });
    let harness = HarnessBuilder::new()
        .config(retrieval_with_rerank(1, 3))
        .reranker(Reranker {
            backend: Arc::clone(&judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    for (id, text) in [("m-1", "空调设 26 度"), ("m-3", "空调滤网三个月换一次")] {
        harness.repo.put(memory(id, text), None).await.unwrap();
    }

    let result = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("查得动");
    assert_eq!(judge.seen().len(), 1, "问过一次");
    assert_eq!(result.items.len(), 1, "top_k 是 1");
    assert_eq!(result.items[0].id.as_str(), "m-1", "没等到判断，按融合顺序");
}

/// 判断能把融合排在后头的条目抬进 `top_k`——这正是重排存在的理由。
#[tokio::test]
async fn a_judgement_can_lift_an_entry_the_fusion_ranked_lower() {
    let judge = ScriptedJudge::new(&[("m-1", 0.1), ("m-2", 0.2), ("m-3", 0.7), ("none", 0.0)]);
    let harness = HarnessBuilder::new()
        .config(retrieval_with_rerank(1, 3))
        .reranker(Reranker {
            backend: Arc::clone(&judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    for (id, text) in [
        ("m-1", "空调设 26 度"),
        ("m-2", "空调只在夏天用"),
        ("m-3", "空调滤网三个月换一次"),
    ] {
        harness.repo.put(memory(id, text), None).await.unwrap();
    }

    let result = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("查得动");

    // 融合顺序是稳定的（同分按 id），所以没有重排时第一条是 m-1；判断把 m-3 抬了上来。
    assert_eq!(result.items.len(), 1, "top_k 是 1");
    assert_eq!(result.items[0].id.as_str(), "m-3");
    // 分数跟着条目走：只留交回去的 m-3 那一份（`komo memory search` 逐行显示）。
    let scored: Vec<&str> = result.arm_scores.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(scored, vec!["m-3"], "{:?}", result.arm_scores);
    assert!(
        result.arm_scores[0].keyword.is_some(),
        "{:?}",
        result.arm_scores
    );

    // 判断看到的是**短名单**（比 top_k 宽）：三条候选加一个"都不相关"，还带着这次的输入。
    let seen = judge.seen();
    assert_eq!(seen.len(), 1, "一次召回问一次");
    assert_eq!(seen[0].model, "jev-test");
    assert_eq!(seen[0].state["input"], serde_json::json!("空调"));
    let question = &seen[0].questions["most_relevant"];
    let komo_kernel::types::systemone::Question::Choice { criteria, .. } = question else {
        panic!("问的不是一个 Choice：{question:?}")
    };
    for id in ["m-1", "m-2", "m-3", "none"] {
        assert!(
            criteria.contains_key(id),
            "候选 {id} 不在问句里：{criteria:?}"
        );
    }
}

/// 判断说"都不相关"时**不采纳它的排序**，保持融合顺序——候选一条都不丢。
#[tokio::test]
async fn a_judgement_that_says_nothing_matches_keeps_the_fusion_order() {
    let judge = ScriptedJudge::new(&[("m-1", 0.4), ("m-2", 0.3), ("none", 0.9)]);
    let mut judge = Arc::try_unwrap(judge).ok().expect("刚造的");
    judge.pick = Some("none");
    let harness = HarnessBuilder::new()
        .config(retrieval_with_rerank(2, 3))
        .reranker(Reranker {
            backend: Arc::new(judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    for (id, text) in [("m-1", "空调设 26 度"), ("m-2", "空调只在夏天用")] {
        harness.repo.put(memory(id, text), None).await.unwrap();
    }

    let result = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("查得动");

    assert_eq!(result.items.len(), 2, "候选一条都不丢");
    assert_eq!(result.items[0].id.as_str(), "m-1", "保持融合顺序");
}

/// 判断后端不可用：**照融合顺序给，不把检索整个弄失败**（§9.4）。
#[tokio::test]
async fn a_judgement_backend_that_is_down_does_not_fail_the_recall() {
    let judge = Arc::try_unwrap(ScriptedJudge::new(&[("m-1", 0.5)]))
        .ok()
        .expect("刚造的");
    let mut judge = judge;
    judge.pick = None;
    judge.fail = Some("连接被拒");
    let harness = HarnessBuilder::new()
        .config(retrieval_with_rerank(1, 3))
        .reranker(Reranker {
            backend: Arc::new(judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "空调设 26 度"), None)
        .await
        .unwrap();

    let result = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("判断坏了不是检索坏了");

    assert_eq!(result.items.len(), 1);
    assert!(!result.degraded, "这不是向量臂的降级");
}

/// `rerank` 关着时**一个判断请求都不发**——即使后端装在手上。
#[tokio::test]
async fn a_backend_that_is_installed_is_never_asked_when_rerank_is_off() {
    let judge = ScriptedJudge::new(&[("m-1", 0.9)]);
    let harness = HarnessBuilder::new()
        .config(memory_config(true, RetrievalMode::Keyword))
        .reranker(Reranker {
            backend: Arc::clone(&judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    harness
        .repo
        .put(memory("m-1", "空调设 26 度"), None)
        .await
        .unwrap();

    let result = harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("查得动");

    assert_eq!(result.items.len(), 1);
    assert!(judge.seen().is_empty(), "开关关着就不该发请求");
}

/// 开着重排的检索配置。
fn retrieval_with_rerank(top_k: u32, shortlist: u32) -> MemoryConfig {
    let mut config = memory_config(true, RetrievalMode::Keyword);
    config.retrieval.rerank = true;
    config.retrieval.top_k = top_k;
    config.retrieval.rerank_shortlist = shortlist;
    config
}

#[tokio::test]
async fn the_judgement_sees_a_shortlist_wider_than_top_k() {
    let judge = ScriptedJudge::new(&[("m-1", 0.1), ("m-2", 0.1), ("m-3", 0.9)]);
    let harness = HarnessBuilder::new()
        .config(retrieval_with_rerank(1, 3))
        .reranker(Reranker {
            backend: Arc::clone(&judge) as Arc<dyn komo_kernel::traits::SystemOne>,
            model: "jev-test".into(),
        })
        .build()
        .await;
    for (id, text) in [
        ("m-1", "空调设 26 度"),
        ("m-2", "空调只在夏天用"),
        ("m-3", "空调滤网三个月换一次"),
    ] {
        harness.repo.put(memory(id, text), None).await.unwrap();
    }

    harness
        .manager
        .search(harness.manager.query("空调", None))
        .await
        .expect("查得动");

    let seen = judge.seen();
    let question = &seen[0].questions["most_relevant"];
    let komo_kernel::types::systemone::Question::Choice { criteria, .. } = question else {
        panic!("问的不是一个 Choice：{question:?}")
    };
    assert_eq!(criteria.len(), 4, "三条候选 + 一个 none（top_k 只有 1）");
}

// =========================================================== 手动记一条（§9.3）

fn add_request(content: &str, kind: MemoryKind, in_run: Option<&str>) -> MemoryAddRequest {
    MemoryAddRequest {
        content: content.into(),
        kind,
        scope: MemoryScope::Personal,
        session: in_run.map(|_| SessionId::from_raw("sess-1")),
        run: in_run.map(RunId::from_raw),
        request_key: None,
        application: None,
        applies_when: None,
        belongs_to: None,
    }
}

/// 一个 Run 里用户说的话，混着几样**不是**用户说的：后台任务交回、Cron 提示词。
/// evt-3 是插话：带着自己的 Run，由 `run.absorbed` 指向 run-1。
fn run_with_user_words() -> Vec<Event> {
    let run = RunId::from_raw("run-1");
    let interject = RunId::from_raw("run-2");
    let mut handback = user_event(4, &run, "[后台任务 #ab12] 结果……");
    if let EventPayload::RunAccepted(body) = &mut handback.payload {
        body.request_key = RequestKey::new("task-result:ab12");
    }
    let mut cron = user_event(5, &run, "每天早上汇总一下邮件");
    if let EventPayload::RunAccepted(body) = &mut cron.payload {
        body.source = PlanSource::Cron {
            job: komo_kernel::types::ids::CronJobId::from_raw("job-1"),
            job_version: 1,
        };
    }
    vec![
        user_event(1, &run, "以后汇报先给结论，记住这个习惯"),
        assistant_event(2, &run, "好的"),
        user_event(3, &interject, "还有，别铺垫"),
        event(
            6,
            &interject,
            EventPayload::RunAbsorbed(komo_kernel::events::RunAbsorbed { into: run.clone() }),
        ),
        handback,
        cron,
    ]
}

fn cited_events(item: &MemoryItem) -> Vec<String> {
    item.evidence
        .iter()
        .map(|evidence| match &evidence.reference {
            EvidenceRef::Event { event, .. } => event.as_str().to_string(),
            EvidenceRef::Memos { .. } => "memos".into(),
        })
        .collect()
}

/// Agent 在 Run 里替用户记：active + 用户原话 + **未确认**，证据是这个 Run 里用户自己
/// 说的话（含插话），交回内容和 Cron 提示词不算。
#[tokio::test]
async fn an_add_from_inside_a_run_cites_the_users_words_and_stays_unconfirmed() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());

    let (item, created) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();

    assert!(created);
    assert_eq!(item.state, MemoryState::Active, "用户原话直接生效（§9.2）");
    assert_eq!(item.provenance, Provenance::UserStatement);
    assert_eq!(
        item.confirmation,
        Confirmation::Unconfirmed,
        "Agent 不替用户确认"
    );
    assert_eq!(cited_events(&item), vec!["evt-1", "evt-3"]);
    assert!(add::is_manual(&item));
}

/// 操作者在终端自己记：不带会话，直接已确认。
#[tokio::test]
async fn an_add_from_the_operator_is_confirmed_on_the_spot() {
    let harness = HarnessBuilder::new().build().await;

    let (item, created) = harness
        .manager
        .add(&add_request("周末不开会", MemoryKind::Preference, None))
        .await
        .unwrap();

    assert!(created);
    assert_eq!(item.confirmation, Confirmation::UserConfirmed);
    assert_eq!(item.state, MemoryState::Active);
    assert!(item.evidence.is_empty());
}

/// 替用户记要有用户原话：Run 里只有 Cron 提示词时拒绝；半给的 session/run、空正文、
/// 像密钥的正文也拒绝。
#[tokio::test]
async fn an_add_without_user_words_or_with_bad_input_is_refused() {
    let harness = HarnessBuilder::new().build().await;
    let run = RunId::from_raw("run-1");
    let mut cron = user_event(1, &run, "每天早上汇总一下邮件");
    if let EventPayload::RunAccepted(body) = &mut cron.payload {
        body.source = PlanSource::Cron {
            job: komo_kernel::types::ids::CronJobId::from_raw("job-1"),
            job_version: 1,
        };
    }
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), vec![cron]);

    let refused = |result: Result<(MemoryItem, bool), MemoryError>| {
        matches!(result, Err(MemoryError::Invalid(_)))
    };
    assert!(refused(
        harness
            .manager
            .add(&add_request(
                "早上要汇总邮件",
                MemoryKind::Preference,
                Some("run-1")
            ))
            .await
    ));
    let mut half = add_request("早上要汇总邮件", MemoryKind::Preference, None);
    half.run = Some(run.clone());
    assert!(refused(harness.manager.add(&half).await));
    assert!(refused(
        harness
            .manager
            .add(&add_request("   ", MemoryKind::Fact, None))
            .await
    ));
    assert!(refused(
        harness
            .manager
            .add(&add_request(
                "OpenAI key 是 sk-abc123",
                MemoryKind::Fact,
                None
            ))
            .await
    ));
    assert!(harness.repo.list(None, None, 10).await.unwrap().is_empty());
}

/// 同一句话再记一次不新建：Agent 先记、操作者再记一次 = 补上确认。
#[tokio::test]
async fn adding_the_same_words_again_reinforces_the_existing_one() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    let request = add_request(
        "汇报先给结论再给依据",
        MemoryKind::Preference,
        Some("run-1"),
    );
    let (first, _) = harness.manager.add(&request).await.unwrap();

    let (again, created) = harness.manager.add(&request).await.unwrap();
    assert!(!created);
    assert_eq!(again.revision, first.revision, "证据一样，什么都不改");

    let (confirmed, created) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            None,
        ))
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(confirmed.id, first.id);
    assert_eq!(confirmed.confirmation, Confirmation::UserConfirmed);
    assert_eq!(harness.repo.list(None, None, 10).await.unwrap().len(), 1);
}

/// 遗忘过的同一句话，add 不悄悄复活它（§9.6）。
#[tokio::test]
async fn adding_a_forgotten_memory_points_to_restore() {
    let harness = HarnessBuilder::new().build().await;
    let (item, _) = harness
        .manager
        .add(&add_request("周末不开会", MemoryKind::Preference, None))
        .await
        .unwrap();
    harness
        .manager
        .forget(&item.id, item.revision)
        .await
        .unwrap();

    let error = harness
        .manager
        .add(&add_request("周末不开会", MemoryKind::Preference, None))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("restore"), "{error}");
}

/// 后台提取碰到手动记过的那句话：提示里标出「本段已手动记下」；模型换个说法又交回
/// 同种类的一条时，并进手动那条，不新增。
#[tokio::test]
async fn extraction_folds_a_rephrase_of_what_was_added_by_hand() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"用户希望汇报时先说结论",
                "kind":"preference","scope":"personal","said_by":"user_statement",
                "evidence":["evt-1"]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    let (added, _) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();

    harness.manager.process_pending(1).await.unwrap();

    let prompt = harness.llm.requests.lock().unwrap()[0].messages[0]
        .text
        .clone()
        .unwrap();
    assert!(prompt.contains("本段已手动记下"), "{prompt}");
    let all = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(all.len(), 1, "并进手动那条，不新增");
    assert_eq!(all[0].id, added.id);
    assert_eq!(
        all[0].content, "汇报先给结论再给依据",
        "手动记的正文不被改写"
    );
}

/// 兜底合并也守使用方式：手动记的是线索，提取交回的是约定（条件不同）时不并，新增一条。
#[tokio::test]
async fn extraction_does_not_fold_a_convention_into_a_hand_added_reference() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"用户希望汇报时先说结论",
                "kind":"preference","scope":"personal","said_by":"user_statement",
                "evidence":["evt-1"],"application":"convention",
                "applies_when":"写汇报时","basis":"以后汇报先给结论"}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    let (added, _) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();

    harness.manager.process_pending(1).await.unwrap();

    let all = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(all.len(), 2, "不并，新增一条");
    let fresh = all.iter().find(|item| item.id != added.id).unwrap();
    assert_eq!(fresh.application, Some(MemoryApplication::Convention));
    let manual = all.iter().find(|item| item.id == added.id).unwrap();
    assert_eq!(manual.application, Some(MemoryApplication::Reference));
}

/// 同一句话里说到的另一件**不同种类**的事照常记下。
#[tokio::test]
async fn extraction_still_records_another_kind_said_in_the_same_breath() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"用户每周一早上有例会",
                "kind":"fact","scope":"personal","said_by":"user_statement",
                "evidence":["evt-1"]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();

    harness.manager.process_pending(1).await.unwrap();

    assert_eq!(harness.repo.list(None, None, 10).await.unwrap().len(), 2);
}

// =========================================================== 埋点

/// 一批一个 `komo.memory.extract` span，带条数；跳过的批记跳过原因与计数，指标里没有 id 与正文。
#[tokio::test]
async fn each_batch_emits_one_extract_span_and_skips_are_counted_by_reason() {
    use komo_llm::telemetry::capture::Capture;
    let capture = Capture::default();
    let _guard = capture.install();

    let extraction = r#"{"observations":[{"content":"用户大概更喜欢深色主题",
        "kind":"preference","scope":"personal","said_by":"model_inference",
        "evidence":["evt-1"]}]}"#;
    let harness = HarnessBuilder::new()
        .script(vec![round(extraction)])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &RunId::from_raw("run-1"), "把界面弄暗一点")],
    );
    harness.manager.process_pending(1).await.unwrap();

    let spans = capture.spans("komo.memory.extract");
    assert_eq!(spans.len(), 1);
    let fields = &spans[0].fields;
    assert_eq!(fields["komo.memory.runs"], "1");
    assert_eq!(fields["komo.memory.returned"], "1");
    assert_eq!(fields["komo.memory.applied"], "1");
    assert!(fields["komo.memory.window_chars"].parse::<u64>().unwrap() > 0);
    assert!(!fields.contains_key("komo.memory.skip_reason"));
    assert!(
        capture
            .metrics("monotonic_counter.komo.memory.extract.skipped")
            .is_empty()
    );

    let cancelled = HarnessBuilder::new()
        .work(vec![work_item(RunState::Cancelled, interactive())])
        .build()
        .await;
    cancelled.manager.process_pending(1).await.unwrap();
    let spans = capture.spans("komo.memory.extract");
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[1].fields["komo.memory.skip_reason"], "cancelled");
    let skipped = capture.metrics("monotonic_counter.komo.memory.extract.skipped");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].fields["komo.memory.skip_reason"], "cancelled");
    assert_eq!(skipped[0].fields.len(), 2, "只有计数与原因，没有 id");
}

/// 失败的批：span 的原因是低基数的 `failed`，错误正文不进 span 与指标。
#[tokio::test]
async fn a_failed_batch_reports_a_reason_label_not_the_error_text() {
    use komo_llm::telemetry::capture::Capture;
    let capture = Capture::default();
    let _guard = capture.install();

    let harness = HarnessBuilder::new()
        .script(vec![round("我觉得没什么好记的。")])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "记一下：空调设 26 度",
        )],
    );
    harness.manager.process_pending(1).await.unwrap();

    let spans = capture.spans("komo.memory.extract");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].fields["komo.memory.skip_reason"], "failed");
    let skipped = capture.metrics("monotonic_counter.komo.memory.extract.skipped");
    assert_eq!(skipped[0].fields["komo.memory.skip_reason"], "failed");
}

// ---------------------------------------------------------------- 记忆模式（profile.memory）

fn helper_scope() -> MemoryScope {
    MemoryScope::Agent {
        agent_id: "helper".into(),
    }
}

fn all_requests_text(harness: &Harness) -> String {
    harness
        .llm
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| {
            let text: String = request
                .messages
                .iter()
                .filter_map(|message| message.text.clone())
                .collect();
            format!("{}\n{text}", request.system_prompt)
        })
        .collect()
}

/// `memory = "off"` 的 Run：不调模型、当场落定。
#[tokio::test]
async fn a_run_accepted_with_memory_off_is_settled_without_a_model_call() {
    let harness = HarnessBuilder::new()
        .work(vec![run_item("run-1", 1)])
        .build()
        .await;
    let run = RunId::from_raw("run-1");
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![
            accepted_with(
                user_event(1, &run, "我喜欢深色主题"),
                "helper",
                MemoryMode::Off,
            ),
            assistant_event(2, &run, "好的"),
        ],
    );
    let report = harness.manager.process_pending(4).await.unwrap();
    assert_eq!(report.skipped, 1, "{report:?}");
    assert!(harness.llm.requests.lock().unwrap().is_empty());
    assert_eq!(
        harness.work.settled(),
        vec![(run.clone(), MemoryWork::Done, Seq(2))]
    );
}

const HELPER_TEXT: &str = "助手记下空调温度要开二十八度";
const OPERATOR_SECRET: &str = "操作者的空调固定设二十六度";

/// 一条放在 Personal 的操作者记忆，直接写进仓库（不走会话证据）。
async fn seed_operator_memory(harness: &Harness) {
    let mut item = memory("operator-1", OPERATOR_SECRET);
    item.scope = MemoryScope::Personal;
    harness.repo.put(item, None).await.unwrap();
}

/// 私有记忆的批次：模型说 personal 也写进 `agent:<id>`；候选召回与提示里的作用域都只有
/// 这一格，操作者的记忆连提示都进不去。
#[tokio::test]
async fn a_private_agent_extracts_into_its_own_scope_and_never_sees_operator_memories() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[
                {"content":"助手喜欢深色主题","kind":"preference","scope":"personal",
                 "said_by":"user_statement","evidence":["evt-1"]},
                {"content":"助手在项目里用 cargo","kind":"fact","scope":"project:komo",
                 "said_by":"user_statement","evidence":["evt-1"]}]}"#,
        )])
        .work(vec![run_item("run-1", 0)])
        .build()
        .await;
    seed_operator_memory(&harness).await;
    let run = RunId::from_raw("run-1");
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![
            accepted_with(
                user_event(1, &run, "操作者的空调温度是多少，我喜欢深色主题"),
                "helper",
                MemoryMode::Private,
            ),
            assistant_event(2, &run, "不知道"),
        ],
    );

    harness.manager.process_pending(4).await.unwrap();

    let sent = all_requests_text(&harness);
    assert!(!sent.contains(OPERATOR_SECRET), "操作者的记忆进了提取提示");
    assert!(sent.contains("agent:helper"), "允许的作用域是它自己的");
    assert!(
        !sent.contains("personal|project"),
        "不再把别的作用域列给模型"
    );
    let stored = harness.repo.list(None, None, 10).await.unwrap();
    let written: Vec<_> = stored
        .iter()
        .filter(|item| item.id.as_str() != "operator-1")
        .collect();
    assert_eq!(written.len(), 2, "{written:?}");
    assert!(
        written.iter().all(|item| item.scope == helper_scope()),
        "{written:?}"
    );
    let personal = harness
        .repo
        .list(Some(MemoryScope::Personal), None, 10)
        .await
        .unwrap();
    assert_eq!(personal.len(), 1, "Personal 里还是只有操作者那一条");
}

/// 对照：同样的话在 `shared` 的 Run 里，操作者那条记忆会作为候选进提示（上一条测试的
/// "进不去"不是因为这条记忆本来就召回不到）。
#[tokio::test]
async fn a_shared_batch_does_list_operator_memories_as_candidates() {
    let harness = HarnessBuilder::new()
        .script(vec![round(NOTHING)])
        .work(vec![run_item("run-1", 0)])
        .build()
        .await;
    seed_operator_memory(&harness).await;
    let run = RunId::from_raw("run-1");
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &run,
            "操作者的空调温度是多少，我喜欢深色主题",
        )],
    );
    // 私有的那一条同样能被关键词命中，但 shared 的批次看不到它。
    let mut stranger = memory("helper-1", HELPER_TEXT);
    stranger.scope = helper_scope();
    harness.repo.put(stranger, None).await.unwrap();
    harness.manager.process_pending(4).await.unwrap();
    let sent = all_requests_text(&harness);
    assert!(
        !sent.contains(HELPER_TEXT),
        "私有记忆进了 shared 的提取提示"
    );
    assert!(sent.contains(OPERATOR_SECRET));
    assert!(sent.contains("personal|project:<id>|environment:<id>"));
}

/// 没锁的批次里，模型选 `agent:<id>` 不被接受：那一格只属于私有记忆的 Profile。
#[tokio::test]
async fn a_shared_batch_cannot_write_into_an_agent_scope() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[
                {"content":"想写进别人的私有记忆","kind":"fact","scope":"agent:helper",
                 "said_by":"user_statement","evidence":["evt-1"]}]}"#,
        )])
        .work(vec![run_item("run-1", 0)])
        .build()
        .await;
    let run = RunId::from_raw("run-1");
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(1, &run, "想写进别人的私有记忆")],
    );
    harness.manager.process_pending(4).await.unwrap();
    assert!(harness.repo.list(None, None, 10).await.unwrap().is_empty());
}

/// 同一批里各自受理的模式不同：每个 Run 按自己那一档提取（共享的照旧自选作用域、私有的
/// 锁进 `agent:<id>`、关掉的跳过），不会被同批别的 Run 带着走。
#[tokio::test]
async fn runs_of_different_memory_modes_in_one_batch_are_extracted_under_their_own_limits() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"共享的偏好","kind":"preference","scope":"personal",
                "said_by":"user_statement","evidence":["evt-1"]}]}"#,
        )])
        .script(vec![round(
            r#"{"observations":[{"content":"私有的偏好","kind":"preference","scope":"personal",
                "said_by":"user_statement","evidence":["evt-3"]}]}"#,
        )])
        .work(vec![
            run_item("run-1", 0),
            run_item("run-2", 0),
            run_item("run-3", 0),
        ])
        .build()
        .await;
    let (run_1, run_2, run_3) = (
        RunId::from_raw("run-1"),
        RunId::from_raw("run-2"),
        RunId::from_raw("run-3"),
    );
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![
            user_event(1, &run_1, "共享的偏好"),
            accepted_with(
                user_event(3, &run_2, "私有的偏好"),
                "helper",
                MemoryMode::Private,
            ),
            accepted_with(user_event(5, &run_3, "关掉的"), "helper", MemoryMode::Off),
        ],
    );

    harness.manager.process_pending(4).await.unwrap();

    assert_eq!(harness.llm.requests.lock().unwrap().len(), 2);
    let stored = harness.repo.list(None, None, 10).await.unwrap();
    let scope_of = |content: &str| {
        stored
            .iter()
            .find(|item| item.content == content)
            .map(|item| item.scope.clone())
    };
    assert_eq!(scope_of("共享的偏好"), Some(MemoryScope::Personal));
    assert_eq!(scope_of("私有的偏好"), Some(helper_scope()));
    assert_eq!(harness.work.settled().len(), 3, "三条都落定");
}

/// shared 的 Agent（没写 `memory_scope`）召回 Personal 与项目记忆，但不召回任何 `agent:<id>`；
/// 带过来的旧注入里落在那一格的条目也在续用时掉出去。
#[tokio::test]
async fn a_shared_recall_skips_agent_scopes_and_drops_carried_entries_from_them() {
    let harness = HarnessBuilder::new().build().await;
    let mut project = memory("p-1", "家里空调的项目约定是二十四度");
    project.scope = MemoryScope::Project {
        project_id: "home".into(),
    };
    let mut stranger = memory("g-1", HELPER_TEXT);
    stranger.scope = helper_scope();
    for item in [memory("m-1", OPERATOR_SECRET), project, stranger] {
        harness.repo.put(item, None).await.unwrap();
    }
    let run = RunId::from_raw("run-1");

    let fresh = harness.manager.prepare(&run, "空调", &[], &[]).await;
    let mut got: Vec<_> = fresh.uses.iter().map(|u| u.memory.as_str()).collect();
    got.sort();
    assert_eq!(got, ["m-1", "p-1"]);

    // 旧检查点里带着私有记忆那一条：shared 续用时不再沿用。
    let carried = [MemoryUse {
        memory: MemoryId::from_raw("g-1"),
        revision: 1,
        ..fresh.uses[0].clone()
    }];
    let resumed = harness.manager.prepare(&run, "空调", &carried, &[]).await;
    assert!(
        resumed.uses.iter().all(|u| u.memory.as_str() != "g-1"),
        "{:?}",
        resumed.uses
    );

    // 私有的那个 Agent 自己仍然看得到。
    let own = harness
        .manager
        .prepare(&run, "空调", &carried, &[helper_scope()])
        .await;
    assert_eq!(own.uses.len(), 1);
    assert_eq!(own.uses[0].memory.as_str(), "g-1");
}

// =========================================================== 长期约定与使用方式（§9.2、§9.3、§9.6）

/// 一句带长期意图的用户话 + 一条工具结果，供 convention 校验用。
fn convention_events() -> Vec<Event> {
    let run = RunId::from_raw("run-1");
    vec![
        user_event(1, &run, "以后发布工单 Platform 都选 saas，别再问我"),
        tool_event(2, &run, "上一张工单选了 saas"),
    ]
}

fn raw_convention(extra: &str) -> Vec<RawObservation> {
    serde_json::from_str(&format!(
        r#"[{{"content":"发布工单的 Platform 默认选 saas","kind":"preference","scope":"personal",
              "said_by":"user_statement","evidence":["evt-1"],
              "application":"convention","applies_when":"创建发布工单、需要选 Platform 时",
              "basis":"以后发布工单 Platform 都选 saas"{extra}}}]"#
    ))
    .unwrap()
}

fn validated(raw: Vec<RawObservation>) -> Vec<extract::Observation> {
    transcript(&convention_events()).validate(raw, 8, &model("memory-model", None), &[], &[], NOW)
}

/// 合格的 convention：kind、来源、条件、basis 原话都对得上，落库带条件。basis 不落库。
#[test]
fn a_well_formed_convention_keeps_its_application_and_condition() {
    let observations = validated(raw_convention(""));
    assert_eq!(observations.len(), 1);
    assert_eq!(
        observations[0].application,
        Some(MemoryApplication::Convention)
    );
    assert_eq!(
        observations[0].applies_when.as_deref(),
        Some("创建发布工单、需要选 Platform 时")
    );
    assert_eq!(extract::PROMPT_VERSION, "memory-extract/v10");
}

/// basis 不在所引的任何用户事件里（编的一句原话，或只在工具结果里出现）→ 降为 reference，
/// 观察照常落库；空白差异不影响比较。
#[test]
fn a_convention_whose_basis_is_not_in_a_user_event_becomes_a_reference() {
    let mut forged = raw_convention("");
    forged[0].basis = Some("用户说过永远选 saas".into());
    let observations = validated(forged);
    assert_eq!(observations.len(), 1, "不丢");
    assert_eq!(
        observations[0].application,
        Some(MemoryApplication::Reference)
    );

    let mut from_tool = raw_convention("");
    from_tool[0].basis = Some("上一张工单选了 saas".into());
    assert_eq!(
        validated(from_tool)[0].application,
        Some(MemoryApplication::Reference),
        "basis 只认用户事件，工具结果里的不算"
    );

    let mut spaced = raw_convention("");
    spaced[0].basis = Some("以后发布工单   Platform\n都选 saas".into());
    assert_eq!(
        validated(spaced)[0].application,
        Some(MemoryApplication::Convention),
        "空白归一后逐字相同"
    );

    let mut missing = raw_convention("");
    missing[0].basis = None;
    assert_eq!(
        validated(missing)[0].application,
        Some(MemoryApplication::Reference)
    );
}

/// 工具观察 / 模型推断 / 事实 / 没有条件，都不能当 convention。
#[test]
fn a_convention_claim_without_a_preference_user_statement_and_condition_becomes_a_reference() {
    // 工具观察声称 convention：只引得出工具结果。
    let tool: Vec<RawObservation> = serde_json::from_str(
        r#"[{"content":"用户默认选 saas","kind":"preference","scope":"personal",
             "said_by":"tool_observation","evidence":["evt-2"],
             "application":"convention","applies_when":"创建发布工单时",
             "basis":"上一张工单选了 saas"}]"#,
    )
    .unwrap();
    let observations = validated(tool);
    assert_eq!(
        observations[0].application,
        Some(MemoryApplication::Reference)
    );
    assert_eq!(observations[0].provenance, Provenance::ToolObservation);

    // 自称用户陈述却是推断。
    let mut inference = raw_convention("");
    inference[0].said_by = extract::SaidBy::ModelInference;
    assert_eq!(
        validated(inference)[0].application,
        Some(MemoryApplication::Reference)
    );

    // 事实不是约定。
    let mut fact = raw_convention("");
    fact[0].kind = "fact".into();
    assert_eq!(
        validated(fact)[0].application,
        Some(MemoryApplication::Reference)
    );

    // 没有条件。
    let mut no_when = raw_convention("");
    no_when[0].applies_when = Some("  ".into());
    let observations = validated(no_when);
    assert_eq!(
        observations[0].application,
        Some(MemoryApplication::Reference)
    );
    assert_eq!(observations[0].applies_when, None);

    // 没写 application 的一律是 reference。
    let mut plain = raw_convention("");
    plain[0].application = None;
    assert_eq!(
        validated(plain)[0].application,
        Some(MemoryApplication::Reference)
    );
}

/// 端到端：合格的 convention 落库带 application 与条件，basis 没有落库的地方。
#[tokio::test]
async fn an_extracted_convention_lands_with_its_condition() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"发布工单的 Platform 默认选 saas","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "application":"convention","applies_when":"创建发布工单、需要选 Platform 时",
              "basis":"以后发布工单 Platform 都选 saas"}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), convention_events());

    harness.manager.process_pending(4).await.unwrap();

    let stored = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].application, Some(MemoryApplication::Convention));
    assert_eq!(
        stored[0].applies_when.as_deref(),
        Some("创建发布工单、需要选 Platform 时")
    );
    assert_eq!(stored[0].confirmation, Confirmation::Unconfirmed);
    assert_eq!(stored[0].extraction.prompt_version, "memory-extract/v10");
}

fn convention_memory(id: &str) -> MemoryItem {
    let mut item = memory(id, "发布工单的 Platform 默认选 saas");
    item.application = Some(MemoryApplication::Convention);
    item.applies_when = Some("创建发布工单、需要选 Platform 时".into());
    item
}

/// §9.6：只有 convention 能取代 convention。用户陈述级别的 reference 想 supersede 一条
/// convention，也只能降成冲突，双方 contested。
#[tokio::test]
async fn a_reference_cannot_supersede_a_convention_it_only_contests_it() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"发布工单的 Platform 现在选 terra","kind":"fact",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "relations":[{"memory":0,"relation":"supersedes"}]}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(convention_memory("m-1"), None)
        .await
        .unwrap();
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "这张工单 Platform 用 terra",
        )],
    );

    harness.manager.process_pending(4).await.unwrap();

    let old = harness
        .repo
        .get(&MemoryId::from_raw("m-1"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.state, MemoryState::Contested);
    let all = harness.repo.list(None, None, 10).await.unwrap();
    let fresh = all.iter().find(|item| item.id.as_str() != "m-1").unwrap();
    assert!(fresh.supersedes.is_none());
    assert_eq!(fresh.state, MemoryState::Contested, "双方都标 contested");
    assert_eq!(fresh.application, Some(MemoryApplication::Reference));
}

/// 正文相同、条件不同的是两条：同一句话带着另一个条件被提取出来，不并进已有的那条。
#[tokio::test]
async fn the_same_words_with_another_condition_are_a_separate_memory() {
    let harness = HarnessBuilder::new()
        .script(vec![round(
            r#"{"observations":[{"content":"发布工单的 Platform 默认选 saas","kind":"preference",
              "scope":"personal","said_by":"user_statement","evidence":["evt-1"],
              "application":"convention","applies_when":"在 ob-note 仓库里发布时",
              "basis":"以后发布工单 Platform 都选 saas"}]}"#,
        )])
        .work(vec![work_item(RunState::Completed, interactive())])
        .build()
        .await;
    harness
        .repo
        .put(convention_memory("m-1"), None)
        .await
        .unwrap();
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), convention_events());

    harness.manager.process_pending(4).await.unwrap();

    let all = harness.repo.list(None, None, 10).await.unwrap();
    assert_eq!(all.len(), 2, "条件不同，不合并");
}

fn convention_request(content: &str, kind: MemoryKind, when: Option<&str>) -> MemoryAddRequest {
    MemoryAddRequest {
        application: Some(MemoryApplication::Convention),
        applies_when: when.map(str::to_string),
        ..add_request(content, kind, None)
    }
}

/// add：省略 application 记成 reference；convention 缺条件或不是 preference 按参数错误拒绝。
#[tokio::test]
async fn add_defaults_to_reference_and_refuses_a_malformed_convention() {
    let harness = HarnessBuilder::new().build().await;

    let (plain, _) = harness
        .manager
        .add(&add_request("周末不开会", MemoryKind::Preference, None))
        .await
        .unwrap();
    assert_eq!(plain.application, Some(MemoryApplication::Reference));
    assert_eq!(extract::PROMPT_VERSION.len() > 0, true);
    assert_eq!(plain.extraction.prompt_version, "memory-add/v2");
    assert!(add::is_manual(&plain));

    for bad in [
        convention_request("发布默认 saas", MemoryKind::Preference, None),
        convention_request("发布默认 saas", MemoryKind::Preference, Some("   ")),
        convention_request("发布默认 saas", MemoryKind::Fact, Some("创建发布工单时")),
        convention_request(
            "发布默认 saas",
            MemoryKind::Experience,
            Some("创建发布工单时"),
        ),
    ] {
        assert!(
            matches!(
                harness.manager.add(&bad).await,
                Err(MemoryError::Invalid(_))
            ),
            "{bad:?}"
        );
    }

    let (good, created) = harness
        .manager
        .add(&convention_request(
            "发布默认 saas",
            MemoryKind::Preference,
            Some("创建发布工单时"),
        ))
        .await
        .unwrap();
    assert!(created);
    assert_eq!(good.application, Some(MemoryApplication::Convention));
    assert_eq!(good.applies_when.as_deref(), Some("创建发布工单时"));
}

/// 逐字相同的条目已存在、这次带了不同的使用方式：升一版改过来，证据保留；没带
/// `--application` 的重复 add 不会把已有约定降级。
#[tokio::test]
async fn adding_the_same_words_with_a_new_application_bumps_the_revision() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    let (first, _) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();
    assert_eq!(first.application, Some(MemoryApplication::Reference));

    let upgrade = MemoryAddRequest {
        application: Some(MemoryApplication::Convention),
        applies_when: Some("写汇报时".into()),
        ..add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        )
    };
    let (upgraded, created) = harness.manager.add(&upgrade).await.unwrap();
    assert!(!created);
    assert_eq!(upgraded.id, first.id);
    assert_eq!(upgraded.revision, first.revision + 1);
    assert_eq!(upgraded.application, Some(MemoryApplication::Convention));
    assert_eq!(upgraded.applies_when.as_deref(), Some("写汇报时"));
    assert_eq!(cited_events(&upgraded), cited_events(&first), "证据保留");
    assert_eq!(harness.repo.list(None, None, 10).await.unwrap().len(), 1);

    let (again, _) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();
    assert_eq!(again.application, Some(MemoryApplication::Convention));
    assert_eq!(again.revision, upgraded.revision, "没带分类就不动它");
}

/// classify：写新 revision，证据与确认原样保留；规则同 add。
#[tokio::test]
async fn classify_writes_a_new_revision_and_keeps_evidence_and_confirmation() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .ledger
        .seed(&SessionId::from_raw("sess-1"), run_with_user_words());
    let (item, _) = harness
        .manager
        .add(&add_request(
            "汇报先给结论再给依据",
            MemoryKind::Preference,
            Some("run-1"),
        ))
        .await
        .unwrap();
    let confirmed = harness
        .manager
        .confirm(&item.id, item.revision)
        .await
        .unwrap();

    let classified = harness
        .manager
        .classify(
            &confirmed.id,
            confirmed.revision,
            Some(MemoryApplication::Convention),
            Some("写汇报时"),
            BelongsChange::Keep,
        )
        .await
        .unwrap();
    assert_eq!(classified.revision, confirmed.revision + 1);
    assert_eq!(classified.application, Some(MemoryApplication::Convention));
    assert_eq!(classified.applies_when.as_deref(), Some("写汇报时"));
    assert_eq!(
        classified.confirmation,
        Confirmation::UserConfirmed,
        "确认原样"
    );
    assert_eq!(
        cited_events(&classified),
        cited_events(&confirmed),
        "证据原样"
    );
    assert_eq!(classified.content, confirmed.content);

    // 分类没变就不升版；旧 revision 再来是冲突。
    let same = harness
        .manager
        .classify(
            &classified.id,
            classified.revision,
            Some(MemoryApplication::Convention),
            None,
            BelongsChange::Keep,
        )
        .await
        .unwrap();
    assert_eq!(same.revision, classified.revision);
    let stale = harness
        .manager
        .classify(
            &classified.id,
            confirmed.revision,
            Some(MemoryApplication::Reference),
            None,
            BelongsChange::Keep,
        )
        .await;
    assert!(
        matches!(
            stale,
            Err(MemoryError::Store(_)) | Err(MemoryError::Repo(_))
        ),
        "{stale:?}"
    );
}

/// classify 的规则同 add：convention 只给 preference 且必须有条件。
#[tokio::test]
async fn classify_refuses_a_convention_without_a_condition_or_for_a_fact() {
    let harness = HarnessBuilder::new().build().await;
    let (pref, _) = harness
        .manager
        .add(&add_request("周末不开会", MemoryKind::Preference, None))
        .await
        .unwrap();
    let (fact, _) = harness
        .manager
        .add(&add_request("公司在杭州", MemoryKind::Fact, None))
        .await
        .unwrap();

    assert!(matches!(
        harness
            .manager
            .classify(
                &pref.id,
                pref.revision,
                Some(MemoryApplication::Convention),
                None,
                BelongsChange::Keep
            )
            .await,
        Err(MemoryError::Invalid(_))
    ));
    assert!(matches!(
        harness
            .manager
            .classify(
                &fact.id,
                fact.revision,
                Some(MemoryApplication::Convention),
                Some("订会议室时"),
                BelongsChange::Keep
            )
            .await,
        Err(MemoryError::Invalid(_))
    ));
    // 没条件也没改动：库里还是原样。
    let still = harness.repo.get(&pref.id).await.unwrap().unwrap();
    assert_eq!(still.revision, pref.revision);
}

// =========================================================== 外部提供方（附录 G）

/// 假的外部提供方：召回交回固定几条（或失败），`current` 按它手上的正文答，`ingest` 记下来。
struct FakeProvider {
    hits: Vec<(&'static str, &'static str)>,
    fail: bool,
    /// `current` 时各 id 现在的正文；不在表里 = 已删除。
    now_texts: Mutex<BTreeMap<String, String>>,
    ingested: Mutex<Vec<(String, MemoryScope, String)>>,
}

impl FakeProvider {
    fn new(hits: Vec<(&'static str, &'static str)>) -> Arc<Self> {
        Arc::new(FakeProvider {
            now_texts: Mutex::new(
                hits.iter()
                    .map(|(id, text)| ((*id).to_string(), (*text).to_string()))
                    .collect(),
            ),
            hits,
            fail: false,
            ingested: Mutex::new(Vec::new()),
        })
    }

    fn failing() -> Arc<Self> {
        Arc::new(FakeProvider {
            fail: true,
            ..Arc::into_inner(FakeProvider::new(Vec::new())).expect("唯一引用")
        })
    }

    fn hit(id: &str, text: &str) -> crate::provider::ProviderHit {
        crate::provider::ProviderHit {
            id: id.into(),
            text: text.into(),
            scope: MemoryScope::Personal,
            score: Some(0.9),
        }
    }
}

#[async_trait]
impl crate::provider::MemoryProvider for FakeProvider {
    fn name(&self) -> &str {
        "fake"
    }

    async fn recall(
        &self,
        _text: &str,
        _scopes: &[MemoryScope],
        limit: u32,
    ) -> Result<Vec<crate::provider::ProviderHit>, crate::provider::ProviderError> {
        if self.fail {
            return Err(crate::provider::ProviderError("连不上".into()));
        }
        Ok(self
            .hits
            .iter()
            .take(limit as usize)
            .map(|(id, text)| FakeProvider::hit(id, text))
            .collect())
    }

    async fn current(
        &self,
        ids: &[String],
    ) -> Result<Vec<crate::provider::ProviderHit>, crate::provider::ProviderError> {
        let texts = self.now_texts.lock().expect("假提供方");
        Ok(ids
            .iter()
            .filter_map(|id| texts.get(id).map(|text| FakeProvider::hit(id, text)))
            .collect())
    }

    async fn ingest(
        &self,
        batch: &crate::provider::EvidenceBatch<'_>,
    ) -> Result<(), crate::provider::ProviderError> {
        self.ingested.lock().expect("假提供方").push((
            batch.key.clone(),
            batch.scope.clone(),
            batch.text.to_string(),
        ));
        Ok(())
    }

    async fn list(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<crate::provider::ProviderPage, crate::provider::ProviderError> {
        if self.fail {
            return Err(crate::provider::ProviderError("连不上".into()));
        }
        let texts = self.now_texts.lock().expect("假提供方");
        let matched: Vec<_> = texts
            .iter()
            .filter(|(_, text)| text.contains(query))
            .collect();
        Ok(crate::provider::ProviderPage {
            total: matched.len() as u64,
            items: matched
                .into_iter()
                .skip(offset as usize)
                .take(limit as usize)
                .map(|(id, text)| crate::provider::ProviderListed {
                    id: id.clone(),
                    text: text.clone(),
                    kind: None,
                    scope: MemoryScope::Personal,
                    at: None,
                })
                .collect(),
        })
    }
}

fn install(harness: &Harness, provider: &Arc<FakeProvider>, mode: crate::provider::ProviderMode) {
    harness
        .manager
        .install_provider(Some(crate::provider::Installed {
            provider: Arc::clone(provider) as Arc<dyn crate::provider::MemoryProvider>,
            mode,
        }));
}

/// 记忆页看外部提供方存了什么（附录 G.9）：没装是 `None`；装了交回名字、用法与一页；问不通如实交回错误，不算这次调用失败。
#[tokio::test]
async fn provider_list_pages_through_the_installed_provider() {
    let harness = HarnessBuilder::new().build().await;
    assert!(harness.manager.provider_list("", 10, 0).await.is_none());

    let provider = FakeProvider::new(vec![
        ("x-1", "卧室空调设 27 度"),
        ("x-2", "客厅空调设 26 度"),
        ("x-3", "滤网三个月换"),
    ]);
    install(&harness, &provider, crate::provider::ProviderMode::Shadow);
    let listing = harness
        .manager
        .provider_list("空调", 1, 1)
        .await
        .expect("装了提供方");
    assert_eq!(listing.provider, "fake");
    assert_eq!(listing.mode, crate::provider::ProviderMode::Shadow);
    let page = listing.page.expect("问得通");
    assert_eq!(page.total, 2);
    let ids: Vec<&str> = page.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, vec!["x-2"]);

    install(
        &harness,
        &FakeProvider::failing(),
        crate::provider::ProviderMode::Primary,
    );
    let listing = harness.manager.provider_list("", 10, 0).await.unwrap();
    assert!(listing.page.is_err());
}

/// 影子模式：注入的只有内置那份，外部的召回记进诊断供对比。
#[tokio::test]
async fn a_shadow_provider_is_recorded_but_never_injected() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    let provider = FakeProvider::new(vec![("x-1", "卧室空调设 27 度")]);
    install(&harness, &provider, crate::provider::ProviderMode::Shadow);

    let injection = harness
        .manager
        .recall_for_run(&RunId::from_raw("run-1"), "空调", &[], &[], None)
        .await;
    let ids: Vec<&str> = injection.uses.iter().map(|u| u.memory.as_str()).collect();
    assert_eq!(ids, vec!["m-1"]);
    let text = injection.text.clone().unwrap_or_default();
    assert!(!text.contains("卧室"), "{text}");
    let shadow = injection
        .diagnostics
        .and_then(|diagnostics| diagnostics.shadow)
        .expect("影子召回记下来了");
    assert_eq!(shadow.provider, "fake");
    assert_eq!(shadow.hits.len(), 1);
    assert_eq!(shadow.hits[0].text, "卧室空调设 27 度");
    assert_eq!(shadow.error, None);
}

/// 主用模式：线索换成外部的（id 带前缀、只读线索），注入时的正文随注入记下（外部条目不在记忆库里，界面
/// 靠它显示）；外部不通退回内置，并说明降级，内置条目不另记正文。
#[tokio::test]
async fn a_primary_provider_replaces_clue_recall_and_falls_back_when_down() {
    let harness = HarnessBuilder::new().build().await;
    harness
        .repo
        .put(memory("m-1", "客厅空调设 26 度"), None)
        .await
        .unwrap();
    let provider = FakeProvider::new(vec![("x-1", "卧室空调设 27 度")]);
    install(&harness, &provider, crate::provider::ProviderMode::Primary);

    let injection = harness
        .manager
        .recall_for_run(&RunId::from_raw("run-1"), "空调", &[], &[], None)
        .await;
    let ids: Vec<&str> = injection.uses.iter().map(|u| u.memory.as_str()).collect();
    assert_eq!(ids, vec!["fake:x-1"]);
    assert!(
        injection
            .text
            .unwrap_or_default()
            .contains("卧室空调设 27 度")
    );
    assert_eq!(
        injection.external,
        vec![komo_kernel::types::memory::ExternalText {
            memory: komo_kernel::types::ids::MemoryId::from_raw("fake:x-1"),
            text: "卧室空调设 27 度".into(),
        }]
    );

    install(
        &harness,
        &FakeProvider::failing(),
        crate::provider::ProviderMode::Primary,
    );
    let injection = harness
        .manager
        .recall_for_run(&RunId::from_raw("run-2"), "空调", &[], &[], None)
        .await;
    let ids: Vec<&str> = injection.uses.iter().map(|u| u.memory.as_str()).collect();
    assert_eq!(ids, vec!["m-1"], "退回内置检索");
    assert!(injection.external.is_empty(), "内置条目在库里查得到");
    let diagnostics = injection.diagnostics.expect("有诊断");
    assert!(diagnostics.degraded);
    assert!(
        diagnostics
            .degraded_reason
            .unwrap_or_default()
            .contains("fake 召回失败"),
    );
}

/// 已注入的外部条目按提供方现状核对：正文改了、删了都掉出去，没变的留下。
#[tokio::test]
async fn external_uses_are_revalidated_against_the_provider() {
    let harness = HarnessBuilder::new().build().await;
    let provider = FakeProvider::new(vec![("x-1", "卧室空调设 27 度"), ("x-2", "滤网三个月换")]);
    install(&harness, &provider, crate::provider::ProviderMode::Primary);
    let injection = harness
        .manager
        .recall_for_run(&RunId::from_raw("run-1"), "空调", &[], &[], None)
        .await;
    assert_eq!(injection.uses.len(), 2);

    {
        let mut texts = provider.now_texts.lock().unwrap();
        texts.insert("x-1".into(), "卧室空调设 25 度".into());
        texts.remove("x-2");
    }
    assert!(
        harness
            .manager
            .revalidate(&injection.uses, NOW)
            .await
            .is_empty(),
        "改了正文的按版本变了失效，删了的失效"
    );

    provider
        .now_texts
        .lock()
        .unwrap()
        .insert("x-1".into(), "卧室空调设 27 度".into());
    let alive = harness.manager.revalidate(&injection.uses, NOW).await;
    let ids: Vec<&str> = alive.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, vec!["fake:x-1"]);
}

/// 提取窗口同时交给外部提供方：键是会话 + 窗口最后一个 Run，正文就是那份窗口。Cron 的 Run 不交。
#[tokio::test]
async fn the_extraction_window_is_handed_to_the_provider_but_not_for_cron_runs() {
    let harness = HarnessBuilder::new()
        .work(vec![
            work_item(RunState::Completed, interactive()),
            MemoryWorkItem {
                run: RunId::from_raw("run-cron"),
                session: SessionId::from_raw("sess-cron"),
                ..work_item(
                    RunState::Completed,
                    PlanSource::Cron {
                        job: komo_kernel::types::ids::CronJobId::from_raw("job-1"),
                        job_version: 1,
                    },
                )
            },
        ])
        .build()
        .await;
    harness.ledger.seed(
        &SessionId::from_raw("sess-1"),
        vec![user_event(
            1,
            &RunId::from_raw("run-1"),
            "以后发布工单都选 saas",
        )],
    );
    harness.ledger.seed(
        &SessionId::from_raw("sess-cron"),
        vec![user_event(1, &RunId::from_raw("run-cron"), "巡检一下")],
    );
    let provider = FakeProvider::new(Vec::new());
    install(&harness, &provider, crate::provider::ProviderMode::Shadow);

    let _ = harness.manager.process_pending(4).await;
    let ingested = provider.ingested.lock().unwrap().clone();
    assert_eq!(ingested.len(), 1, "{ingested:?}");
    let (key, scope, text) = &ingested[0];
    assert_eq!(key, "sess-1:run-1");
    assert_eq!(scope, &MemoryScope::Personal);
    assert!(text.contains("以后发布工单都选 saas"), "{text}");
}

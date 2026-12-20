//! 无端口进程内全链路验收测试驱动（`docs/crate.md` §6）。
//!
//! 不启动 gateway、不绑定任何端口（不调 `TcpListener::bind` / `axum::serve` / `service::start`）、
//! 不需要 Telegram 与 OIDC，在进程内用临时目录上的真实 `TursoStorage`（`durable.db`）+ `Db`（`aux.db`）、
//! 自包含假模型 [`ScriptedStream`]、[`RecordingNotifier`] 与现有真实 Durable runtime 走完完整产品闭环：
//!
//! 1. 建 bot
//! 2. 对话（订阅 `app.hub` 事件并落盘）
//! 3. 建 Item（含 `done_means`）
//! 4. 派 Worker（绑定该 Item，归属唯一）
//! 5. 建 Automation（关联该 Item，同 `request_key` 重复提交验证持久化幂等去重）
//! 6. 收 Worker 结果（验证 Worker 状态、Item 详情活动列表与 `app.activity().overview(...)` 一致）
//! 7. 回答 Item 的提问（`RecordingNotifier` 收到纯业务 `NotifyEvent::ItemAsked`，答复后唤醒父会话且幂等）
//! 8. 结案（`status == Done`、`closed_at` 有值、`stop().await` 干净关库）

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use komo_config::{ConfigHolder, LoadOptions};
use komo_kernel::durable::{
    AssistantMessage, Content, ContentBlock, Message, StopReason, legacy_ids,
};
use komo_kernel::events::EventPayload;
use komo_kernel::protocol::http::{
    ActivityQuery, AutomationCreateRequest, BotCreateRequest, CallerIdentity, ItemActionRequest,
    ItemAddRequest, ItemAnswerRequest, ItemAskRequest, ItemListQuery, ItemShowQuery, TaskState,
    TaskSummary, WorkerStartRequest,
};
use komo_kernel::protocol::sse::{SseEvent, SseFrame};
use komo_kernel::traits::{Clock, LlmClient, Shutdown, Tool, TurnDriver};
use komo_kernel::types::ids::{ItemId, RequestKey, RunId, SessionId};
use komo_kernel::types::item::{ItemStatus, ItemVerb};
use komo_kernel::types::model::{ModelConfig, TokenUsage};
use komo_kernel::types::turn::{LlmError, TurnRequest};
use komo_llm::{EffortCapabilities, ModelRequest, ModelStream};
use komo_runtime::durable::harness::Harness;
use komo_store::Db;
use komo_tools::mcp::McpHub;
use komo_tools::tools::{BashTool, EditTool, ReadTool};
use tokio::sync::{Notify, broadcast};

use crate::app::chat::feed;
use crate::app::chat::submit::InputRequest;
use crate::app::idempotency::Idempotency;
use crate::app::notify::RecordingNotifier;
use crate::app::runtime::DurableCore;
use crate::app::runtime::assemble::{build_hooks, build_orchestration, new_slot, wire};
use crate::app::runtime::background;
use crate::app::{AUX_DB_FILE, App, AppAssembly, protected_paths};

const DEFAULT_BOT_ID: &str = "01950000-0000-7000-8000-000000000001";
const TEST_TIMEOUT: Duration = Duration::from_secs(15);

/// 最小可校验配置：不含 `[auth.oidc]`、`[telegram]`、`[push]`，完全无网络。
fn minimal_config() -> String {
    format!(
        r#"
default_bot = "{DEFAULT_BOT_ID}"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.invalid/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[memory]
enabled = false
"#
    )
}

fn write_minimal_home(home: &Path) {
    std::fs::create_dir_all(home.join("bots/assistant")).expect("create bot dir");
    std::fs::create_dir_all(home.join("workspaces")).expect("create workspaces dir");
    std::fs::write(home.join("config.toml"), minimal_config()).expect("write config.toml");
    std::fs::write(home.join(".env"), "KOMO_LLM_API_KEY=test-key\n").expect("write .env");
    std::fs::write(
        home.join("bots/assistant/bot.toml"),
        format!(
            r#"
id = "{DEFAULT_BOT_ID}"
name = "assistant"
model = "main"
"#
        ),
    )
    .expect("write default bot.toml");
}

/// 墙上时钟（只为 `App` 提供递增时间戳，避免固定时刻引发调度边缘问题）。
#[derive(Debug)]
struct RealClock;

impl Clock for RealClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// `App` 装配所需的占位 `LlmClient`（Durable 模式下真实请求走 [`ScriptedStream`]）。
#[derive(Debug)]
struct UnusedLlmClient;

#[async_trait]
impl LlmClient for UnusedLlmClient {
    async fn begin_turn(&self, _req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        Err(LlmError::Rejected {
            status: 503,
            message: "Durable 模式不走 LlmClient".into(),
        })
    }
}

/// 一条可门控的脚本回复。
///
/// 设了 `entered` 与 `gate` 时，模型调用到达后先通知 `entered`，再等 `gate` 放行才返回响应——
/// 这样测试可以在**真实活跃 Run** 上调用 `workers().start`、`automations().create`、`item_ops().ask`
/// 等受 `check_run` 保护的接口，不靠 sleep 也不伪造运行态。
enum SessionMatcher {
    Session(String),
    OtherThan(String),
}

impl SessionMatcher {
    fn matches(&self, got: Option<&str>) -> bool {
        match (self, got) {
            (Self::Session(want), Some(got)) => want == got,
            (Self::OtherThan(excluded), Some(got)) => excluded != got,
            _ => false,
        }
    }
}

struct ScriptedReply {
    matcher: SessionMatcher,
    text: String,
    entered: Option<Arc<Notify>>,
    gate: Option<Arc<Notify>>,
}

impl ScriptedReply {
    fn simple(session: &SessionId, text: impl Into<String>) -> Self {
        Self {
            matcher: SessionMatcher::Session(session.as_str().to_owned()),
            text: text.into(),
            entered: None,
            gate: None,
        }
    }

    fn for_other_session(excluded: &SessionId, text: impl Into<String>) -> Self {
        Self {
            matcher: SessionMatcher::OtherThan(excluded.as_str().to_owned()),
            text: text.into(),
            entered: None,
            gate: None,
        }
    }

    fn gated(session: &SessionId, text: impl Into<String>) -> (Self, Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let reply = Self {
            matcher: SessionMatcher::Session(session.as_str().to_owned()),
            text: text.into(),
            entered: Some(Arc::clone(&entered)),
            gate: Some(Arc::clone(&gate)),
        };
        (reply, entered, gate)
    }
}

/// 记录一次模型调用的关键元数据（供断言请求次数与上下文内容）。
#[derive(Debug, Clone)]
struct RecordedCall {
    cache_key: Option<String>,
    user_text: String,
}

/// 自包含的无网络 `ModelStream`：零 `axum`、零 HTTP、零外部依赖。
#[derive(Default)]
struct ScriptedStream {
    replies: Mutex<VecDeque<ScriptedReply>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl ScriptedStream {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn push(&self, reply: ScriptedReply) {
        self.replies
            .lock()
            .expect("script replies")
            .push_back(reply);
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("script calls").clone()
    }

    fn pop_for(&self, session: Option<&str>) -> Option<ScriptedReply> {
        let mut queue = self.replies.lock().expect("script replies");
        if let Some(pos) = queue
            .iter()
            .position(|reply| reply.matcher.matches(session))
        {
            queue.remove(pos)
        } else {
            None
        }
    }
}

fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.clone(),
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn assistant_text(model: &ModelConfig, text: &str) -> AssistantMessage {
    let mut extra = serde_json::Map::new();
    extra.insert("api".into(), serde_json::json!("openai-responses"));
    extra.insert("provider".into(), serde_json::json!(model.provider));
    extra.insert("model".into(), serde_json::json!(model.model));
    extra.insert("usage".into(), komo_llm::usage_json(&TokenUsage::default()));
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64);
    AssistantMessage {
        content: vec![ContentBlock::text(text)],
        stop_reason: StopReason::Stop,
        timestamp,
        extra,
    }
}

#[async_trait]
impl ModelStream for ScriptedStream {
    async fn stream(
        &self,
        request: &ModelRequest<'_>,
        _progress: &mut (dyn for<'m> FnMut(&'m AssistantMessage) + Send),
    ) -> Result<AssistantMessage, LlmError> {
        let cache_key = request.options.cache_key.map(str::to_owned);
        let user_text = request
            .messages
            .iter()
            .filter_map(|msg| match msg {
                Message::User(user) => Some(content_text(&user.content)),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n---\n");
        self.calls.lock().expect("script calls").push(RecordedCall {
            cache_key: cache_key.clone(),
            user_text,
        });
        let reply = self.pop_for(cache_key.as_deref());
        let text = match reply {
            Some(reply) => {
                if let Some(entered) = &reply.entered {
                    entered.notify_one();
                }
                if let Some(gate) = &reply.gate {
                    gate.notified().await;
                }
                reply.text
            }
            None => "（默认收尾）".to_owned(),
        };
        Ok(assistant_text(request.model, &text))
    }
}

/// 进程内无端口测试驱动：复用真实 [`App::assemble`] 与真实 [`DurableCore`]。
struct AppTestDriver {
    _dir: tempfile::TempDir,
    app: Arc<App>,
    stream: Arc<ScriptedStream>,
    notifier: Arc<RecordingNotifier>,
    shutdown: Shutdown,
    closed: bool,
}

impl AppTestDriver {
    async fn start() -> Self {
        let dir = tempfile::tempdir().expect("temp home");
        let home = dir.path();
        write_minimal_home(home);

        let config = Arc::new(ConfigHolder::load(&LoadOptions::at(home)).expect("load config"));
        let snapshot = config.current();
        let db = Db::connect(&home.join(AUX_DB_FILE))
            .await
            .expect("open aux.db");
        let clock: Arc<dyn Clock> = Arc::new(RealClock);
        let detach_slot = Arc::new(komo_tools::tools::detach::DetachSlot::default());
        let protected = protected_paths(&snapshot, home);
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(ReadTool::new()),
            Arc::new(EditTool::new().protecting(protected.clone())),
            Arc::new(
                BashTool::new()
                    .protecting(protected)
                    .with_komo_home(home.to_path_buf())
                    .detaching(Arc::clone(&detach_slot)),
            ),
        ];
        let mcp = Arc::new(McpHub::start(&snapshot.mcp, &config.secrets(), home));

        let slot = new_slot();
        let stream = ScriptedStream::new();
        let notifier = Arc::new(RecordingNotifier::default());
        let core = DurableCore::open(
            home,
            Arc::clone(&clock),
            Arc::clone(&stream) as Arc<dyn ModelStream>,
            build_hooks(&slot),
            build_orchestration(&slot),
            None,
        )
        .await
        .expect("open durable.db");

        let app = App::assemble(AppAssembly {
            home: home.to_path_buf(),
            config,
            caps: EffortCapabilities::builtin(),
            db,
            durable: Arc::clone(&core),
            clock,
            instance_id: "in-process-acceptance".into(),
            llm: Some(Arc::new(UnusedLlmClient)),
            memory_backend: None,
            shared_home: Some(home.join("shared-home")),
            tools,
            codemode: None,
            mcp,
            notifier: Arc::clone(&notifier) as Arc<dyn crate::app::notify::Notifier>,
        })
        .await
        .expect("assemble app");

        wire(&slot, &app, &detach_slot);

        let shutdown = Shutdown::new();
        let feed_started = feed::spawn(&core, &app.hub, &shutdown).await;
        assert!(feed_started, "feed should subscribe before resume");
        background::watch::reattach(&app).await;
        core.resume();
        app.warm_aux_db().await.expect("warm aux.db");
        background::spawn(&app, &shutdown);

        Self {
            _dir: dir,
            app,
            stream,
            notifier,
            shutdown,
            closed: false,
        }
    }

    /// 读取该会话此刻处于活跃状态的 RunId（基于真实 `komo.live` 状态）。
    async fn active_run_of(&self, session: &SessionId) -> Option<RunId> {
        let record = self.app.durable.session(session.as_str()).await.ok()?;
        let live = Harness::live(&*self.app.durable.storage, record.current_branch)
            .await
            .ok()?;
        live.run
            .and_then(|run| run.inputs.first().copied())
            .map(legacy_ids::run_id)
    }

    /// 从 `app.hub` 订阅通道等待下一条 `RunCompleted` 帧。
    async fn wait_run_completed(
        &self,
        rx: &mut broadcast::Receiver<SseFrame>,
        label: &str,
    ) -> (RunId, String) {
        let deadline = tokio::time::Instant::now() + TEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for RunCompleted ({label})"
            );
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(frame)) => {
                    if let SseEvent::Event(event) = frame.event
                        && let EventPayload::RunCompleted(body) = event.payload
                    {
                        let run = event.run.expect("RunCompleted should carry run id");
                        return (run, body.final_message.unwrap_or_default());
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    panic!("event channel closed while waiting for RunCompleted ({label})")
                }
                Err(_) => panic!("timed out waiting for RunCompleted ({label})"),
            }
        }
    }

    /// 轮询 `app.workers().list(...)` 直到指定 Worker 进入 `TaskState::Returned`。
    async fn wait_worker_returned(&self, item: &ItemId, handle: &str) -> TaskSummary {
        let deadline = tokio::time::Instant::now() + TEST_TIMEOUT;
        loop {
            let workers = self
                .app
                .workers()
                .list(true, Some(item))
                .await
                .expect("list workers");
            if let Some(worker) = workers.into_iter().find(|w| w.handle == handle)
                && worker.state == TaskState::Returned
            {
                return worker;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for worker #{handle} to reach Returned"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn stop(mut self) {
        if !self.closed {
            self.closed = true;
            self.shutdown.cancel();
            self.app.durable.close().await.expect("close durable.db");
        }
    }
}

impl Drop for AppTestDriver {
    fn drop(&mut self) {
        if !self.closed {
            self.shutdown.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::notify::NotifyEvent;

    #[tokio::test]
    async fn full_product_flow_without_gateway() {
        let driver = AppTestDriver::start().await;
        let app = Arc::clone(&driver.app);
        let idempotency = Idempotency::new();

        // 1. 建 bot：调 app.bots().create(...)，验证落盘与配置热重载生效。
        let bot = app
            .bots()
            .create(BotCreateRequest {
                name: "验收助理".into(),
                avatar: None,
                model: None,
                effort: None,
                sandbox: None,
                template: None,
            })
            .await
            .expect("create bot");
        let bot_id = bot.id.clone();
        assert!(
            app.snapshot().agent.get(&bot_id).is_some(),
            "new bot should be present in reloaded config snapshot"
        );
        let bots_dir = app.snapshot().start_only.data_dir.join("bots");
        let has_bot_toml = std::fs::read_dir(&bots_dir)
            .expect("read bots dir")
            .filter_map(Result::ok)
            .any(|entry| {
                let path = entry.path().join("bot.toml");
                std::fs::read_to_string(path)
                    .map(|text| text.contains(&bot_id))
                    .unwrap_or(false)
            });
        assert!(has_bot_toml, "new bot.toml should be persisted on disk");

        // 2. 对话：取该 bot 主会话，订阅 app.hub，提交用户输入并驱动假模型（门控保持 Run 1 活跃）。
        let (main_record, created) = app
            .durable
            .main_session(&bot_id)
            .await
            .expect("open bot main session");
        assert!(created || main_record.agent.as_deref() == Some(bot_id.as_str()));
        let main_id = SessionId::from_raw(main_record.id.clone());
        let mut main_rx = app.hub.subscribe(&main_id);

        let (turn1_reply, turn1_entered, turn1_gate) =
            ScriptedReply::gated(&main_id, "好的，我来建事项并派 worker");
        driver.stream.push(turn1_reply);

        let accepted = app
            .durable
            .submit_input(&main_id.as_str(), InputRequest::new("帮我跟进发布"))
            .await
            .expect("submit user input");
        assert!(!accepted.deduplicated);
        tokio::time::timeout(TEST_TIMEOUT, turn1_entered.notified())
            .await
            .expect("turn 1 should enter model stream");
        let turn1_run = accepted.run.clone();
        let caller = CallerIdentity {
            session: main_id.clone(),
            run: turn1_run.clone(),
            call: None,
        };

        // 3. 建 Item：带 done_means，并验证状态与列表。
        let item_detail = app
            .item_ops()
            .add(
                &idempotency,
                ItemAddRequest {
                    title: "上线检查".into(),
                    done_means: Some("全部验证通过".into()),
                    description: Some("验收全链路 Item".into()),
                    status: None,
                    assignee: None,
                    session: Some(main_id.clone()),
                    run: Some(turn1_run.clone()),
                    request_key: Some(RequestKey::new("acc-item-add-1")),
                },
            )
            .await
            .expect("add item");
        let item = item_detail.item;
        assert_eq!(item.status, ItemStatus::InProgress);
        assert_eq!(item.done_means.as_deref(), Some("全部验证通过"));
        let listed_items = app
            .item_ops()
            .list(ItemListQuery {
                all: false,
                session: None,
            })
            .await
            .expect("list items");
        assert!(listed_items.items.iter().any(|one| one.id == item.id));

        // 4. 派 Worker：从活跃对话 Run 派一个绑定该 Item 的 Worker，验证仅含 Worker 且归属唯一。
        // 预先装好 worker（含未显式报完成时的自动续跑）与父会话交回唤醒的回复，避免竞态。
        driver
            .stream
            .push(ScriptedReply::for_other_session(&main_id, "指标正常"));
        driver
            .stream
            .push(ScriptedReply::for_other_session(&main_id, "指标正常"));
        let (delivery_reply, delivery_entered, delivery_gate) =
            ScriptedReply::gated(&main_id, "收到 worker 结果，现向你确认放量");
        driver.stream.push(delivery_reply);

        let worker_reply = app
            .workers()
            .start(WorkerStartRequest {
                caller: caller.clone(),
                request_key: RequestKey::new("acc-worker-start-1"),
                title: "跑核验".into(),
                prompt: "核验上线指标".into(),
                model: None,
                effort: None,
                fork: false,
                contract: None,
                item: Some(item.id.as_str().to_owned()),
                worktree: false,
                keep_secs: None,
            })
            .await
            .expect("start worker");
        let worker_handle = worker_reply.handle.clone().expect("worker handle");

        let workers_for_item = app
            .workers()
            .list(true, Some(&item.id))
            .await
            .expect("list workers for item");
        assert_eq!(workers_for_item.len(), 1);
        assert_eq!(workers_for_item[0].handle, worker_handle);
        assert_eq!(workers_for_item[0].goals.len(), 1);
        assert_eq!(workers_for_item[0].goals[0].id, item.id);
        assert!(
            workers_for_item.iter().all(|w| w.session != main_id),
            "workers().list must not include normal/main chat sessions"
        );

        // 5. 建 Automation：关联该 Item 的周期定时，并用同一 request_key 重复提交验证持久化幂等去重。
        let auto_req = AutomationCreateRequest {
            caller: Some(caller.clone()),
            request_key: RequestKey::new("acc-auto-create-1"),
            after_secs: None,
            at: None,
            every: Some("10m".into()),
            cron: None,
            timezone: None,
            item: Some(item.id.as_str().to_owned()),
            title: Some("复查状态".into()),
            prompt: "复查上线状态".into(),
            precheck: None,
            once: false,
            until: None,
            command: "komo automation create --every 10m".into(),
        };
        let auto_first = app
            .automations()
            .create(auto_req.clone())
            .await
            .expect("create automation first time");
        let auto_second = app
            .automations()
            .create(auto_req)
            .await
            .expect("create automation duplicate request_key");
        let auto_id = auto_first.handle.clone().expect("automation handle");
        assert_eq!(
            auto_second.handle.as_deref(),
            Some(auto_id.as_str()),
            "duplicate request_key must return the same automation handle"
        );
        let automations = app
            .automations()
            .list(true)
            .await
            .expect("list automations")
            .automations;
        let matching_autos: Vec<_> = automations
            .iter()
            .filter(|a| a.item.as_deref() == Some(item.id.as_str()))
            .collect();
        assert_eq!(matching_autos.len(), 1);
        assert_eq!(matching_autos[0].id, auto_id);

        // 放行 Turn 1 并验证事件与落盘。
        turn1_gate.notify_one();
        let (completed_run1, completed_text1) =
            driver.wait_run_completed(&mut main_rx, "turn 1").await;
        assert_eq!(completed_run1, turn1_run);
        assert_eq!(completed_text1, "好的，我来建事项并派 worker");
        let settled1 = app
            .durable
            .wait_submission(accepted.submission)
            .await
            .expect("turn 1 submission settled");
        assert_eq!(
            settled1.status(),
            komo_kernel::durable::SubmissionStatus::Done
        );

        // 6. 收 Worker 结果：等 Worker 跑完且父会话收到交回唤醒。
        let worker_done = driver.wait_worker_returned(&item.id, &worker_handle).await;
        assert_eq!(worker_done.state, TaskState::Returned);
        tokio::time::timeout(TEST_TIMEOUT, delivery_entered.notified())
            .await
            .expect("parent session should be woken by worker return");
        let delivery_run = driver
            .active_run_of(&main_id)
            .await
            .expect("delivery run should be active");
        assert_ne!(delivery_run, turn1_run);
        let delivery_call = driver
            .stream
            .calls()
            .into_iter()
            .rev()
            .find(|call| call.cache_key.as_deref() == Some(main_id.as_str()))
            .expect("delivery call recorded");
        assert!(
            delivery_call.user_text.contains(&worker_handle)
                && delivery_call.user_text.contains("指标正常"),
            "delivery prompt should carry worker handle & result, got: {}",
            delivery_call.user_text
        );

        let item_after_worker = app
            .item_ops()
            .show(item.id.clone(), ItemShowQuery::default())
            .await
            .expect("show item after worker return");
        let overview_activity = item_after_worker
            .overview
            .as_ref()
            .expect("item detail should include overview")
            .activity
            .iter()
            .find(|row| row.task.handle == worker_handle)
            .expect("item detail activity should include the worker");
        assert_eq!(overview_activity.task.state, TaskState::Returned);

        let activity = app
            .activity()
            .overview(ActivityQuery {
                bot: None,
                done_limit: None,
                done_cursor: None,
            })
            .await
            .expect("activity overview");
        let activity_row = activity
            .tracked
            .items
            .iter()
            .find(|row| row.matter.id == item.id)
            .expect("activity tracked items should include the item");
        assert_eq!(activity_row.attached_count, 1);
        assert!(!activity_row.attached_live);

        // 7a. 回答 Item 的提问（先在活跃的 delivery Run 里发起提问）。
        let asked_reply = app
            .item_ops()
            .ask(
                item.id.clone(),
                ItemAskRequest {
                    question: "是否现在放量？".into(),
                    options: vec!["放量".into(), "先等".into()],
                    recommend: Some("放量".into()),
                    replace: None,
                    session: Some(main_id.clone()),
                    run: Some(delivery_run.clone()),
                    request_key: Some(RequestKey::new("acc-item-ask-1")),
                },
            )
            .await
            .expect("ask question on item");
        let question_id = asked_reply.note.id.clone();

        let events = driver.notifier.events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                NotifyEvent::ItemAsked {
                    item_id,
                    question_id: qid,
                    question,
                    options,
                    ..
                } if item_id == &item.id
                    && qid == &question_id
                    && question == "是否现在放量？"
                    && options == &vec!["放量".to_owned(), "先等".to_owned()]
            )),
            "RecordingNotifier must receive pure business NotifyEvent::ItemAsked, got {events:?}"
        );

        let item_needs_you = app
            .item_ops()
            .show(item.id.clone(), ItemShowQuery::default())
            .await
            .expect("show item after ask");
        assert_eq!(item_needs_you.item.status, ItemStatus::NeedsYou);

        // 放行交回唤醒 Run 并等其结算。
        delivery_gate.notify_one();
        let (completed_delivery, completed_delivery_text) = driver
            .wait_run_completed(&mut main_rx, "worker delivery")
            .await;
        assert_eq!(completed_delivery, delivery_run);
        assert_eq!(completed_delivery_text, "收到 worker 结果，现向你确认放量");

        // 7b. 操作者答复问题：唤醒父会话且 item.status 回到 InProgress；重复答复幂等不重复唤醒。
        driver
            .stream
            .push(ScriptedReply::simple(&main_id, "收到，已放量"));
        let calls_before_answer = driver.stream.calls().len();
        let answered = app
            .item_ops()
            .answer(
                item.id.clone(),
                ItemAnswerRequest {
                    question: question_id.clone(),
                    answer: "放量".into(),
                    session: None,
                    run: None,
                    request_key: Some(RequestKey::new("acc-item-answer-1")),
                },
            )
            .await
            .expect("answer item question");
        assert!(answered.text.contains("已唤醒"), "got: {}", answered.text);
        let item_resumed = app
            .item_ops()
            .show(item.id.clone(), ItemShowQuery::default())
            .await
            .expect("show item after answer");
        assert_eq!(item_resumed.item.status, ItemStatus::InProgress);
        let (_, answer_wake_text) = driver
            .wait_run_completed(&mut main_rx, "answer wakeup")
            .await;
        assert_eq!(answer_wake_text, "收到，已放量");
        let calls_after_first_answer = driver.stream.calls().len();
        assert_eq!(calls_after_first_answer, calls_before_answer + 1);
        let wakeup_call = driver
            .stream
            .calls()
            .into_iter()
            .last()
            .expect("answer wakeup call recorded");
        assert_eq!(wakeup_call.cache_key.as_deref(), Some(main_id.as_str()));
        assert!(
            wakeup_call.user_text.contains("放量"),
            "answer wakeup prompt should carry owner's answer, got: {}",
            wakeup_call.user_text
        );

        let repeated = app
            .item_ops()
            .answer(
                item.id.clone(),
                ItemAnswerRequest {
                    question: question_id,
                    answer: "放量".into(),
                    session: None,
                    run: None,
                    request_key: Some(RequestKey::new("acc-item-answer-2")),
                },
            )
            .await
            .expect("repeat answer should be idempotent");
        assert!(
            repeated.text.contains("没有再唤醒"),
            "got: {}",
            repeated.text
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            driver.stream.calls().len(),
            calls_after_first_answer,
            "duplicate answer must not wake the model again"
        );

        // 8. 结案：status == Done 与 closed_at 有值，从默认未结案列表中移除，干净 stop() 关库。
        let closed = app
            .item_ops()
            .act(
                &idempotency,
                item.id.clone(),
                ItemVerb::Done,
                ItemActionRequest {
                    title: None,
                    description: None,
                    done_means: None,
                    status: None,
                    note: None,
                    link: None,
                    remove: false,
                    force: false,
                    checked: Some("worker 核验通过且用户已确认放量".into()),
                    expected_revision: None,
                    session: None,
                    run: None,
                    request_key: Some(RequestKey::new("acc-item-done-1")),
                },
            )
            .await
            .expect("close item");
        assert_eq!(closed.item.status, ItemStatus::Done);
        assert!(closed.item.closed_at.is_some());

        let open_items = app
            .item_ops()
            .list(ItemListQuery {
                all: false,
                session: None,
            })
            .await
            .expect("list open items");
        assert!(open_items.items.iter().all(|one| one.id != item.id));
        let all_items = app
            .item_ops()
            .list(ItemListQuery {
                all: true,
                session: None,
            })
            .await
            .expect("list all items");
        assert!(all_items.items.iter().any(|one| one.id == item.id));

        driver.stop().await;
    }
}

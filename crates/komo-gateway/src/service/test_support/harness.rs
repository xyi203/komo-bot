//! 集成测试目标共用的那一台 Gateway。
//!
//! 「真数据目录、真 `service::start`、内存发送口、脚本化模型」搬到这里，各目标的 `harness.rs`
//! 只留自己特有的那几个助手——cron 的触发记录断言、memory 的假向量后端。
//!
//! **真的东西一个没少**：真 config.toml、真 durable.db / aux.db、真 TcpListener、真 harness
//! 引擎。替身只有一个——模型，因为它要钱。聊天渠道删除后（`docs/redesign.md` P17）消息一律走
//! HTTP（[`TestGateway::say`]）或 `DurableCore::submit_input`。
//!
//! 两套门面，因为两种测试问的是两个问题：
//!
//! - [`GatewayBuilder`] / [`TestGateway`]：**一台起着的 Gateway**，围着它发 HTTP、提交消息
//!   （chat / memory）。
//! - [`Home`] / [`Gw`]：**一个数据目录**，可以反复起落（cron / recovery 的"重启之后"）。
//!
//! 它们共用同一个 `start`，分别只在"谁持有临时目录"。

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use komo_kernel::protocol::http::{InterventionSummary, RunDetail, SubmitRunResponse};
use komo_kernel::traits::{LlmClient, Tool};
use komo_kernel::types::ids::{RunId, Seq, SessionId};
use komo_kernel::types::status::RunState;
use komo_llm::ModelStream;

use crate::service::state::GatewayState;
use crate::service::{Running, ServiceOptions, start};

pub use komo_app::test_support::{
    DEFAULT_BOT_ID, DEFAULT_ENV, FakeLlm, assistant_of, call_round, config_toml, home_config,
    is_host_note, multi_call_round, stream_key, text_round, trailing_tool_results, turn_request,
    write_home,
};

// ---------------------------------------------------------------- 起一台

/// 起一台 Gateway 要给的东西。
pub struct GatewayBuilder {
    config: String,
    env: String,
    llm: Option<Arc<dyn LlmClient>>,
    memory_backend: Option<Arc<dyn komo_app::memory::Backend>>,
    home: Option<PathBuf>,
    tools: Vec<Arc<dyn Tool>>,
    stream: Option<Arc<dyn ModelStream>>,
    auto_title: bool,
}

impl GatewayBuilder {
    pub fn new(config: &str) -> Self {
        GatewayBuilder {
            config: config.to_string(),
            env: DEFAULT_ENV.to_string(),
            llm: None,
            memory_backend: None,
            home: None,
            tools: Vec::new(),
            stream: None,
            auto_title: false,
        }
    }

    /// 打开"首轮跑完给会话起标题"（注入模型时默认关着：那次多出来的请求会吃掉脚本里下一段）。
    /// 打开之后，起标题的那次调用是脚本里**紧跟在首轮回复之后**的一段。
    pub fn auto_title(mut self, on: bool) -> Self {
        self.auto_title = on;
        self
    }

    /// 注入无状态的模型后端（harness 的主模型）。
    pub fn stream(mut self, stream: Arc<dyn ModelStream>) -> Self {
        self.stream = Some(stream);
        self
    }

    /// `FakeLlm` 同时是 `LlmClient` 与 `ModelStream`：两条路都装上同一个，脚本与观察口共用。
    pub fn fake_llm(mut self, llm: Arc<FakeLlm>) -> Self {
        self.llm = Some(Arc::clone(&llm) as Arc<dyn LlmClient>);
        self.stream = Some(llm as Arc<dyn ModelStream>);
        self
    }

    /// 多挂一个测试工具（[`super::Gate`]）。
    pub fn tool(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn env(mut self, env: &str) -> Self {
        self.env = env.to_string();
        self
    }

    pub fn llm(mut self, llm: Arc<dyn LlmClient>) -> Self {
        self.llm = Some(llm);
        self
    }

    /// 注入记忆后端（替身）；不注入就按配置里的 `[memory.hindsight]` 造。
    pub fn memory_backend(mut self, backend: Arc<dyn komo_app::memory::Backend>) -> Self {
        self.memory_backend = Some(backend);
        self
    }

    /// 复用一个已有的数据目录（"停机再起来"的测试用）。
    pub fn at(mut self, home: &Path) -> Self {
        self.home = Some(home.to_path_buf());
        self
    }

    pub async fn start(self) -> TestGateway {
        install_crypto();
        let (home_dir, home) = match self.home {
            Some(path) => (None, path),
            None => {
                let dir = tempfile::tempdir().expect("临时数据目录");
                let path = dir.path().to_path_buf();
                (Some(dir), path)
            }
        };
        write_home(&home, &self.config, &self.env);
        super::install_test_tools(&home, self.tools);
        super::enable_auto_title(&home, self.auto_title);

        let running = start(ServiceOptions {
            home: Some(home.clone()),
            // 端口 0：内核挑一个空的，发现文件里写的是真实地址。
            listen: Some("127.0.0.1:0".into()),
            llm: self.llm,
            stream: self.stream,
            memory_backend: self.memory_backend,
            // 共享 skill 目录也钉在这份临时数据目录上（§5.6）：否则跑测试那台机器上
            // `~/.agents/skills` 里有什么，别的测试的断言就跟着变。
            shared_home: Some(home.clone()),
            telemetry: None,
        })
        .await
        .expect("Gateway 起得来");

        TestGateway {
            _home_dir: home_dir,
            home,
            env: self.env,
            running: Some(running),
        }
    }
}

/// 一台起着的 Gateway。
pub struct TestGateway {
    /// 临时目录的所有权；`None` = 目录是别人的（`at` 复用的那一种）。
    _home_dir: Option<tempfile::TempDir>,
    pub home: PathBuf,
    /// 起这一台时用的 `.env`——重启要用**同一份**，否则第二次起来会缺钥匙。
    env: String,
    running: Option<Running>,
}

impl TestGateway {
    /// 默认配置：没有额外的段，`FakeLlm::finisher("好")` 当模型。
    pub async fn start() -> TestGateway {
        GatewayBuilder::new(&home_config())
            .fake_llm(FakeLlm::finisher("好"))
            .start()
            .await
    }

    fn running(&self) -> &Running {
        self.running.as_ref().expect("Gateway 还在跑")
    }

    pub fn state(&self) -> &Arc<GatewayState> {
        &self.running().state
    }

    /// 这个 Session 的全部合成事件（见 [`Gw::events`]）。
    pub async fn events(&self, session: &str) -> Vec<komo_kernel::events::Event> {
        events_of(self.state(), &SessionId::from_raw(session)).await
    }

    pub fn base_url(&self) -> &str {
        &self.running().base_url
    }

    pub fn token(&self) -> &str {
        &self.running().state.token
    }

    /// 主会话（`GET /v1/home-session`，没有就建）。
    pub async fn home_session(&self) -> SessionId {
        let (code, body) = self.get("/v1/home-session").await;
        assert_eq!(code, 200, "{body}");
        serde_json::from_str::<komo_kernel::protocol::http::SessionSummary>(&body)
            .expect("主会话")
            .session
    }

    /// 往主会话提交一条输入（`POST /v1/sessions/{id}/runs`，`request_key` 持久去重），
    /// 返回 `(会话, run)`。`interject = true` 是网页的"插话"：忙时并进当前 Run。
    pub async fn say_in(
        &self,
        session: &SessionId,
        text: &str,
        key: &str,
        interject: bool,
    ) -> SubmitRunResponse {
        let (code, body) = self
            .post(
                &format!("/v1/sessions/{session}/runs"),
                serde_json::json!({ "request_key": key, "text": text, "interject": interject }),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        serde_json::from_str(&body).expect("回执")
    }

    /// 往主会话说一句话（不插话）。返回 `(会话, run)`。
    pub async fn say(&self, text: &str, key: &str) -> (SessionId, RunId) {
        let session = self.home_session().await;
        let receipt = self.say_in(&session, text, key, false).await;
        (session, receipt.run)
    }

    /// 改 config.toml（热重载的测试用）。
    pub fn write_config(&self, config: &str) {
        let path = self.home.join("config.toml");
        std::fs::write(&path, config).expect("写 config.toml");
        // mtime 的粒度可能是秒；把时间推一下，`changed_since` 才看得出来。
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        let _ = std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(later)));
    }

    pub async fn reload(&self) {
        komo_app::reload::reload(&self.state().app)
            .await
            .expect("新配置装得上");
    }

    /// 停机（放锁、删发现文件）。数据目录留着。
    pub async fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop().await;
        }
    }

    /// 停机再按**同一个数据目录**起一台（"重启之后"的测试用）。
    pub async fn restart_with(&mut self, config: &str) {
        self.stop().await;
        let builder = GatewayBuilder::new(config)
            .env(&self.env)
            .at(&self.home)
            .fake_llm(FakeLlm::finisher("好"));
        let TestGateway { running, .. } = builder.start().await;
        self.running = running;
    }

    pub async fn get(&self, path: &str) -> (u16, String) {
        self.request(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: serde_json::Value) -> (u16, String) {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    /// 同上，但把响应体当 JSON 读（`tests/memory` 断言的是字段）。
    pub async fn get_json(&self, path: &str) -> (u16, serde_json::Value) {
        let (code, body) = self.get(path).await;
        (code, as_json(body))
    }

    pub async fn post_json(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let (code, body) = self.post(path, body).await;
        (code, as_json(body))
    }

    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, String) {
        request(self.base_url(), self.token(), method, path, body).await
    }

    /// 待处理清单（两类一起，§7.5）。
    pub async fn interventions(&self) -> Vec<InterventionSummary> {
        let (code, body) = self.get_json("/v1/interventions").await;
        assert_eq!(code, 200, "{body}");
        serde_json::from_value(body["interventions"].clone()).expect("清单读得出")
    }

    /// 等清单里出现这条 Run 的介入（最多 20 秒）。
    pub async fn wait_intervention(&self, run: &RunId) -> InterventionSummary {
        wait_intervention_in(|| self.interventions(), run).await
    }

    /// `POST /v1/interventions/{handle}/answer`（§7.5），断言 200。
    pub async fn answer(&self, handle: &str, verdict: &str) -> String {
        let body = serde_json::json!({ "verdict": verdict });
        let (code, body) = self
            .post(&format!("/v1/interventions/{handle}/answer"), body)
            .await;
        assert_eq!(code, 200, "{body}");
        body
    }

    /// 记一次答复的接口（`POST /v1/interventions/{handle}/answer`）**不做 200 断言**的
    /// 版本：要验错误码（422）的时候用它。
    pub async fn answer_raw(&self, handle: &str, verdict: &str) -> (u16, serde_json::Value) {
        self.post_json(
            &format!("/v1/interventions/{handle}/answer"),
            serde_json::json!({ "verdict": verdict }),
        )
        .await
    }

    /// 等这条 run 的输入 submission 结算（`done` 或 `unanswered`，最多 20 秒），返回那条记录。
    /// `RunId` 是 run 首个输入 submission 的十进制 ID。
    pub async fn wait_run(&self, run: &RunId) -> komo_kernel::durable::SubmissionRecord {
        wait_run(self.state(), run).await
    }

    /// 全部会话（含已删除的）的"来源"：主会话是 `home`，其余是 `source`（没有就是空串）。
    /// 任务会话与 cron 会话不算（聊天测试里没有它们）。
    pub async fn origins(&self) -> Vec<String> {
        use komo_kernel::durable::SessionKind;
        let core = self.state().core().expect("durable");
        core.list_sessions(true)
            .await
            .expect("读得出")
            .into_iter()
            .filter_map(|record| match record.kind {
                SessionKind::Main => Some("home".to_owned()),
                SessionKind::Normal => Some(record.source.unwrap_or_default()),
                SessionKind::Task | SessionKind::Cron => None,
            })
            .collect()
    }

    /// 来源为 `origin`（`home` 或某个 `source`）的会话 ID。
    pub async fn session_of(&self, origin: &str) -> Option<String> {
        use komo_kernel::durable::SessionKind;
        let core = self.state().core().expect("durable");
        core.list_sessions(true)
            .await
            .expect("读得出")
            .into_iter()
            .find(|record| match record.kind {
                SessionKind::Main => origin == "home",
                _ => record.source.as_deref() == Some(origin),
            })
            .map(|record| record.id)
    }

    /// 把一个会话逻辑删除到 `deleted`（HTTP `POST /v1/sessions/{id}/delete {"now":true}`，
    /// 即 W4a 的 lifecycle：`closing` → 撤回排队输入 → abort → `deleted`）。测"被删的会话不再接消息"用。
    pub async fn soft_delete(&self, session: &str) {
        let (code, body) = self
            .post_json(
                &format!("/v1/sessions/{session}/delete"),
                serde_json::json!({ "now": true }),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["state"], "deleted", "{body}");
    }

    /// 一个 Session 的全部合成事件（`Gw` 与 `TestGateway` 共用）。
    pub async fn events_of(
        state: &GatewayState,
        session: &SessionId,
    ) -> Vec<komo_kernel::events::Event> {
        let core = state.core().expect("Durable 模式");
        komo_app::chat::feed::backfill(&*core.storage, session.as_str(), Seq(0))
            .await
            .expect("读得出事件")
    }

    /// 一个会话里受理过的输入 submission 数（排队的、并进别人 run 的都算一条）。
    pub async fn inputs(&self, session: &str) -> usize {
        inputs_of(self.state(), session).await
    }
}

// ---------------------------------------------------------------- 一个数据目录

/// 一个真实的数据目录，可以反复起落。
pub struct Home {
    dir: tempfile::TempDir,
}

impl Default for Home {
    fn default() -> Self {
        Home::new()
    }
}

impl Home {
    pub fn new() -> Home {
        Home::with_config(&home_config())
    }

    pub fn with_config(config: &str) -> Home {
        install_crypto();
        let dir = tempfile::tempdir().expect("临时数据目录");
        write_home(dir.path(), config, DEFAULT_ENV);
        Home { dir }
    }

    /// 之后在这个数据目录起的 Gateway 是否自动起会话标题（见 [`GatewayBuilder::auto_title`]）。
    pub fn auto_title(&self, on: bool) {
        super::enable_auto_title(self.dir.path(), on);
    }

    /// 之后每次在这个数据目录起 Gateway 都多挂这几个测试工具（[`super::Gate`]）。
    pub fn install_tools(&self, tools: Vec<Arc<dyn Tool>>) {
        super::install_test_tools(self.dir.path(), tools);
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn workspace(&self) -> PathBuf {
        self.dir.path().join("workspaces")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.dir.path().join("sessions")
    }

    pub fn session_dir(&self, session: &SessionId) -> PathBuf {
        self.sessions_dir().join(session.as_str())
    }

    /// 起一台 Gateway。**同一个数据目录**，再调一次就是"重启"。`llm` 同时当辅助调用的
    /// `LlmClient` 与 harness 的 `ModelStream`。
    pub async fn start(&self, llm: Arc<FakeLlm>) -> Gw {
        let running = start(ServiceOptions {
            home: Some(self.dir.path().to_path_buf()),
            listen: Some("127.0.0.1:0".into()),
            llm: Some(Arc::clone(&llm) as Arc<dyn LlmClient>),
            stream: Some(llm as Arc<dyn ModelStream>),
            memory_backend: None,
            shared_home: Some(self.dir.path().to_path_buf()),
            telemetry: None,
        })
        .await
        .expect("Gateway 起得来");
        let base = running.base_url.clone();
        let token = running.state.token.clone();
        Gw {
            running,
            base,
            token,
        }
    }

    /// 停机之后单独打开 durable.db 读（同样要**先 stop**：Turso 对库文件持进程独占锁）。
    pub async fn open_durable(&self) -> komo_store::durable::TursoStorage {
        komo_store::durable::TursoStorage::open(self.dir.path())
            .await
            .expect("打开 durable.db")
    }
}

/// 一台起着的 Gateway（`Home` 起的那一种）。
pub struct Gw {
    pub running: Running,
    base: String,
    token: String,
}

impl Gw {
    pub fn state(&self) -> &Arc<GatewayState> {
        &self.running.state
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub async fn get(&self, path: &str) -> (u16, String) {
        self.request(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: serde_json::Value) -> (u16, String) {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: serde_json::Value) -> (u16, String) {
        self.request(reqwest::Method::PATCH, path, Some(body)).await
    }

    /// 同上，但把响应体当 JSON 读（§8.10 的 `PurgeBlocked` 正文就是一份数据）。
    pub async fn get_json(&self, path: &str) -> (u16, serde_json::Value) {
        let (code, body) = self.get(path).await;
        (code, as_json(body))
    }

    pub async fn post_json(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let (code, body) = self.post(path, body).await;
        (code, as_json(body))
    }

    /// 待处理清单（两类一起，§7.5）。
    pub async fn interventions(&self) -> Vec<InterventionSummary> {
        let (code, body) = self.get_json("/v1/interventions").await;
        assert_eq!(code, 200, "{body}");
        serde_json::from_value(body["interventions"].clone()).expect("清单读得出")
    }

    /// 等清单里出现这条 Run 的介入（最多 20 秒）。
    pub async fn wait_intervention(&self, run: &RunId) -> InterventionSummary {
        wait_intervention_in(|| self.interventions(), run).await
    }

    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, String) {
        request(&self.base, &self.token, method, path, body).await
    }

    /// 开一个会话。
    pub async fn open_session(&self) -> SessionId {
        let (code, body) = self.post("/v1/sessions", serde_json::json!({})).await;
        assert_eq!(code, 200, "{body}");
        let summary: komo_kernel::protocol::http::SessionSummary =
            serde_json::from_str(&body).expect("会话");
        summary.session
    }

    /// 提交一条输入。
    pub async fn submit(&self, session: &SessionId, key: &str, text: &str) -> SubmitRunResponse {
        let (code, body) = self
            .post(
                &format!("/v1/sessions/{session}/runs"),
                serde_json::json!({ "request_key": key, "text": text }),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        serde_json::from_str(&body).expect("提交")
    }

    pub async fn run_detail(&self, run: &RunId) -> RunDetail {
        self.try_run_detail(run).await.expect("读得到运行详情")
    }

    /// 这个 Session 的全部事件，按 seq（与 `GET /v1/sessions/{id}/events` 的补读同一个投影）。
    pub async fn events(&self, session: &SessionId) -> Vec<komo_kernel::events::Event> {
        events_of(self.state(), session).await
    }

    /// 同上，但读不出来时把**原话**带回来——一个中间损坏的会话该报损坏，不该是
    /// 一个 `None`（§8.5）。
    pub async fn try_run_detail(&self, run: &RunId) -> Result<RunDetail, String> {
        let (status, body) = self.get(&format!("/v1/runs/{run}")).await;
        if status != 200 {
            return Err(body);
        }
        serde_json::from_str(&body).map_err(|error| error.to_string())
    }

    /// 这个 Run 现在什么状态：由 submission / entry 拼（`GET /v1/runs/{id}` 读的就是那份），
    /// 所以读详情。
    pub async fn db_state(&self, run: &RunId) -> RunState {
        self.run_detail(run).await.summary.state
    }

    pub async fn wait_db_state<F: Fn(RunState) -> bool>(
        &self,
        run: &RunId,
        done: F,
        what: &str,
    ) -> RunState {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut last = RunState::Queued;
        while std::time::Instant::now() < deadline {
            last = self.db_state(run).await;
            if done(last) {
                return last;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("等了 20 秒 run {run} 还没到「{what}」，现在是 {last:?}");
    }

    pub async fn run_state(&self, run: &RunId) -> RunState {
        self.db_state(run).await
    }

    /// 这条 Run 现在**在等什么**（§8.4 的第二维）。`None` = 它没停在等待上。
    pub async fn db_wait(&self, run: &RunId) -> Option<komo_kernel::types::status::WaitReason> {
        self.run_detail(run).await.summary.wait
    }

    /// 等它停在 `waiting` 上并说得出在等什么，返回那个理由。
    ///
    /// 「`Waiting` 的 Run 一定说得出在等什么」是这套状态机的验收口径（§8.4）：一条
    /// `waiting` 却答不出理由的 Run 是损坏，所以这里直接 panic。
    pub async fn wait_waiting(&self, run: &RunId) -> komo_kernel::types::status::WaitReason {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut last = None;
        while std::time::Instant::now() < deadline {
            if self.db_state(run).await == RunState::Waiting {
                match self.db_wait(run).await {
                    Some(wait) => return wait,
                    None => panic!("run {run} 是 waiting 却说不出在等什么（§8.4）"),
                }
            }
            last = self.db_wait(run).await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("等了 20 秒 run {run} 还没停在等待上，现在是 {last:?}");
    }

    pub async fn wait_state<F: Fn(RunState) -> bool>(
        &self,
        run: &RunId,
        done: F,
        what: &str,
    ) -> RunDetail {
        self.wait_db_state(run, done, what).await;
        self.run_detail(run).await
    }

    pub async fn wait_terminal(&self, run: &RunId) -> RunDetail {
        self.wait_state(run, |status| status.is_terminal(), "终态")
            .await
    }

    /// `POST /v1/interventions/{handle}/answer`（§7.5），断言 200。
    pub async fn answer(&self, handle: &str, verdict: &str) -> String {
        let body = serde_json::json!({ "verdict": verdict });
        let (code, body) = self
            .post(&format!("/v1/interventions/{handle}/answer"), body)
            .await;
        assert_eq!(code, 200, "{body}");
        body
    }

    /// 停机（放锁、删发现文件）。数据目录留着。
    pub async fn stop(self) {
        self.running.stop().await;
    }
}

// ---------------------------------------------------------------- 零碎

/// `RunId`（首个输入 submission 的十进制 ID）→ submission。
// W1a/W0a：`komo_kernel::durable::legacy_ids::submission_of` 合进来后换成它。
fn submission_of(run: &RunId) -> komo_kernel::durable::SubmissionId {
    let raw: u64 = run
        .as_str()
        .parse()
        .unwrap_or_else(|_| panic!("{run} 不是 Durable 的 RunId（十进制 submission ID）"));
    komo_kernel::durable::SubmissionId::new(raw)
}

/// 一个 Session 的全部合成事件（`Gw` 与 `TestGateway` 共用）。
pub async fn events_of(
    state: &GatewayState,
    session: &SessionId,
) -> Vec<komo_kernel::events::Event> {
    let core = state.core().expect("Durable 模式");
    komo_app::chat::feed::backfill(&*core.storage, session.as_str(), Seq(0))
        .await
        .expect("读得出事件")
}

/// 一个会话里受理过的输入 submission 数（排队的、并进别人 run 的都算一条）。
pub async fn inputs_of(state: &GatewayState, session: &str) -> usize {
    use komo_kernel::durable::SubmissionKind;
    use komo_kernel::durable::storage::{ConversationQuery, SubmissionQuery};
    let core = state.core().expect("Durable 模式");
    let conversations = core
        .storage
        .scan_conversations(
            &ConversationQuery {
                session: Some(session.to_owned()),
                ..ConversationQuery::default()
            },
            10_000,
            None,
        )
        .await
        .expect("读得出")
        .items;
    let mut count = 0;
    for conversation in conversations {
        let page = core
            .storage
            .scan_submissions(
                &SubmissionQuery {
                    conversation: Some(conversation.id),
                    ..SubmissionQuery::default()
                },
                10_000,
                None,
            )
            .await
            .expect("读得出");
        count += page
            .items
            .iter()
            .filter(|record| matches!(record.kind, SubmissionKind::Input { .. }))
            .count();
    }
    count
}

/// 轮询 submission 状态直到结算（最多 20 秒）。`TestGateway::wait_run` 两份共用。
pub async fn wait_run(state: &GatewayState, run: &RunId) -> komo_kernel::durable::SubmissionRecord {
    use komo_kernel::durable::SubmissionStatus;
    let core = state.core().expect("wait_run 只用在 Durable 模式下");
    let id = submission_of(run);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(record) = core.storage.submission(id).await.expect("读得出")
            && matches!(
                record.status(),
                SubmissionStatus::Done | SubmissionStatus::Unanswered
            )
        {
            return record;
        }
        if std::time::Instant::now() >= deadline {
            panic!("等了 20 秒 run {run} 的输入还没有结算");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn request(
    base: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (u16, String) {
    let mut request = reqwest::Client::new()
        .request(method, format!("{base}{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("请求发得出去");
    let status = response.status().as_u16();
    (status, response.text().await.unwrap_or_default())
}

fn as_json(body: String) -> serde_json::Value {
    serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body))
}

/// 等某条 Run 的介入出现在清单里（最多 20 秒）。
async fn wait_intervention_in<F, Fut>(list: F, run: &RunId) -> InterventionSummary
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Vec<InterventionSummary>>,
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(found) = list()
            .await
            .into_iter()
            .find(|one| one.run.as_ref() == Some(run))
        {
            return found;
        }
        if std::time::Instant::now() >= deadline {
            panic!("等了 20 秒 run {run} 也没有出现在待处理清单里");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// reqwest 用 `rustls-no-provider`：provider 由 `komo` 的 `main` 装（§13.4）。测试进程里
/// 没有那个 `main`，所以这里装一次——**只装一次**。
pub fn install_crypto() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// 等一个条件成真（或超时）。
pub async fn eventually<F: Fn() -> bool>(what: &str, done: F) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("等了 5 秒还没有：{what}");
}

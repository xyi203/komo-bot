//! 测 app 行为的那一台 app：不带 HTTP，其余都是真的。
//!
//! 真数据目录、真 config.toml、真 durable.db / aux.db，走 [`crate::boot`] 同一条启动序列
//! （`prepare_bot_migration → Boot::open → assemble → recover → start_background`，停机是 `close_durable`），
//! 次序与 gateway 的 `service::start` / `Running::stop` 里属于 app 的那一半逐步一致；没有的只是端口、
//! 实例锁、发现文件、Telegram 与 HTTP。替身只有两个：模型（它要钱）与通知出口（[`RecordingNotifier`]，
//! 断言用）。
//!
//! 两套门面，因为两种测试问的是两个问题（与 gateway 的 `test_support::harness` 同名同形，
//! 测试体搬过来时不必改写）：
//!
//! - [`GatewayBuilder`] / [`TestGateway`]：**一台起着的 app**，围着它提交消息、读状态；
//! - [`Home`] / [`Gw`]：**一个数据目录**，可以反复起落（"重启之后"）。
//!
//! 它们共用同一个 [`start`]，分别只在"谁持有临时目录"。提交输入走 [`DurableCore::submit_input`]
//! （同 HTTP 的 `POST /v1/sessions/{id}/runs`：先挂看客再提交），读状态走 `app.chats()` 等门面。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::{SubmissionId, SubmissionRecord};
use komo_kernel::events::Event;
use komo_kernel::protocol::http::{
    InterventionAnswerResponse, InterventionListQuery, InterventionSummary, InterventionVerdict,
    RunDetail,
};
use komo_kernel::traits::{Clock, LlmClient, Shutdown, Tool};
use komo_kernel::types::ids::{RunId, Seq, SessionId};
use komo_kernel::types::status::RunState;
use komo_llm::ModelStream;
use komo_runtime::durable::harness::WhenBusy;

use crate::boot::{Boot, BootOptions, close_durable};
use crate::chat::chats::WEB_SOURCE;
use crate::chat::sessions::NewSession;
use crate::chat::submit::{Accepted, InputRequest};
use crate::config::{ConfigHolder, LoadOptions};
use crate::durable::DurableCore;
use crate::notify::{Notifier, RecordingNotifier};
use crate::{App, SystemClock};

pub use super::{
    DEFAULT_BOT_ID, DEFAULT_ENV, FakeLlm, assistant_of, call_round, config_toml, home_config,
    is_host_note, multi_call_round, stream_key, text_round, trailing_tool_results, turn_request,
    write_home,
};

/// 停机时给手上的任务多少时间收尾（与 gateway 的 `DRAIN` 同值）。
const DRAIN: Duration = Duration::from_secs(10);

/// [`TestGateway::with`] / [`TestGateway::configured`] / [`TestGateway::start`] 写的 `.env`。
const BARE_ENV: &str = "KOMO_LLM_API_KEY=test-key\nTELEGRAM_BOT_TOKEN=test-bot-token\n";

/// 没有 `[model.job]`、`[memory]` 只设了 `extract_idle` 的那份配置（原 gateway 单测用的 `config_toml`）。
/// 和 [`config_toml`]（带 job 模型、记忆关着）是两份不同的配置，哪份该用哪份看原来的测试。
pub fn bare_config_toml(extra: &str) -> String {
    format!(
        r#"
default_bot = "{DEFAULT_BOT_ID}"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[memory]
extract_idle = "10m"
{extra}
"#
    )
}

/// reqwest 用 `rustls-no-provider`：provider 由 `komo` 的 `main` 装。测试进程里没有那个 `main`，
/// 所以在这里装一次——**只装一次**。rustls 只是 komo-app 的 dev-dependency，所以只有 komo-app 自己的单测
/// 能装；别的 crate 用这套脚手架时由它们自己装（gateway 的 harness 就是）。
#[cfg(test)]
fn install_crypto() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[cfg(not(test))]
fn install_crypto() {}

// ---------------------------------------------------------------- 起一台

/// 起一台 app 要给的东西。
pub struct StartOptions {
    pub home: PathBuf,
    /// 辅助调用的模型后端；`None` = 按配置造。
    pub llm: Option<Arc<dyn LlmClient>>,
    /// harness 的主模型；`None` = 按配置造路由后端。
    pub stream: Option<Arc<dyn ModelStream>>,
    /// 记忆后端；`None` = 按 `[memory.hindsight]` 造。
    pub memory_backend: Option<Arc<dyn crate::memory::Backend>>,
}

/// 一台起着的 app。
pub struct Running {
    pub app: Arc<App>,
    pub shutdown: Shutdown,
    pub notifier: Arc<RecordingNotifier>,
}

impl Running {
    /// 正常停机：与 gateway 的 `Running::stop` 同一次序——先停止接收新执行，再带超时地关 `durable.db`
    /// （放掉 Turso 的文件锁）。
    pub async fn stop(self) {
        self.shutdown.cancel();
        close_durable(&self.app.durable, DRAIN).await;
    }
}

impl Drop for Running {
    /// 没调 `stop` 就丢了（测试 panic、或本来就不关心）：至少让后台循环收工。
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// 起一台，返回句柄。
pub async fn start(options: StartOptions) -> Running {
    install_crypto();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let instance_id = komo_kernel::types::ids::uuid_v7_at(clock.now()).to_string();

    // Phase 1 迁移准备：先于读配置（同 gateway）。
    let prepared_migration =
        crate::config::prepare_bot_migration(&options.home, clock.now()).expect("bot 迁移准备得了");

    // 读配置。**校验不过一个快照都不装。**
    let config = Arc::new(ConfigHolder::load(&LoadOptions::at(&options.home)).expect("配置装得上"));
    let home = config.home().to_path_buf();

    // 开库、造工具、开 `DurableCore`。
    let boot = Boot::open(BootOptions {
        home,
        config: Arc::clone(&config),
        clock: Arc::clone(&clock),
        instance_id,
        scripted_tools: match options.stream.as_deref() {
            Some(stream) => super::scripted_stream(stream),
            None => false,
        },
        stream: options.stream,
        llm: options.llm,
        memory_backend: options.memory_backend,
        // 共享 skill 目录也钉在这份临时数据目录上（§5.6）：否则跑测试那台机器上
        // `~/.agents/skills` 里有什么，别的测试的断言就跟着变。
        shared_home: Some(options.home.clone()),
        prepared_migration,
    })
    .await
    .expect("app 起得来");

    let notifier = Arc::new(RecordingNotifier::default());
    let booted = boot
        .assemble(Arc::clone(&notifier) as Arc<dyn Notifier>)
        .await
        .expect("app 装得上");

    // 引擎恢复：订阅与看客先就位，再 `core.resume()`（次序见 `Booted::recover`）；然后是后台循环。
    let shutdown = Shutdown::new();
    let _ = booted.recover(&shutdown).await;
    booted.start_background(&shutdown).await;

    Running {
        app: Arc::clone(&booted.app),
        shutdown,
        notifier,
    }
}

/// 起一台 app 要给的东西（[`TestGateway`] 的那一种，临时目录归它）。
pub struct GatewayBuilder {
    config: String,
    env: String,
    llm: Option<Arc<dyn LlmClient>>,
    memory_backend: Option<Arc<dyn crate::memory::Backend>>,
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
    pub fn memory_backend(mut self, backend: Arc<dyn crate::memory::Backend>) -> Self {
        self.memory_backend = Some(backend);
        self
    }

    /// 复用一个已有的数据目录（"停机再起来"的测试用）。
    pub fn at(mut self, home: &Path) -> Self {
        self.home = Some(home.to_path_buf());
        self
    }

    pub async fn start(self) -> TestGateway {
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

        let running = start(StartOptions {
            home: home.clone(),
            llm: self.llm,
            stream: self.stream,
            memory_backend: self.memory_backend,
        })
        .await;

        TestGateway {
            _home_dir: home_dir,
            home,
            env: self.env,
            running: Some(running),
        }
    }
}

/// 一台起着的 app。
pub struct TestGateway {
    /// 临时目录的所有权；`None` = 目录是别人的（`at` 复用的那一种）。
    _home_dir: Option<tempfile::TempDir>,
    pub home: PathBuf,
    /// 起这一台时用的 `.env`——重启要用**同一份**，否则第二次起来会缺钥匙。
    env: String,
    running: Option<Running>,
}

impl TestGateway {
    /// 默认配置（[`bare_config_toml`]），不注入模型（按配置造，用不到就不会被调用）。
    pub async fn start() -> TestGateway {
        TestGateway::configured(&bare_config_toml("")).await
    }

    /// 配置自己给，不注入模型。
    pub async fn configured(config: &str) -> TestGateway {
        GatewayBuilder::new(config).env(BARE_ENV).start().await
    }

    /// 配置与模型替身自己给：`llm` 同时当 `LlmClient`（辅助调用）与 `ModelStream`（harness），
    /// 脚本与 `requests` / `turns()` 的观察口共用。
    pub async fn with(config: &str, llm: Arc<FakeLlm>) -> TestGateway {
        GatewayBuilder::new(config)
            .env(BARE_ENV)
            .fake_llm(llm)
            .start()
            .await
    }

    fn running(&self) -> &Running {
        self.running.as_ref().expect("app 还在跑")
    }

    pub fn state(&self) -> &Arc<App> {
        &self.running().app
    }

    /// 通知出口的记录（断言 `NotifyEvent` 用）。
    pub fn notifier(&self) -> &Arc<RecordingNotifier> {
        &self.running().notifier
    }

    /// 这个 Session 的全部合成事件（见 [`Gw::events`]）。
    pub async fn events(&self, session: &str) -> Vec<Event> {
        events_of(self.state(), &SessionId::from_raw(session)).await
    }

    /// 主会话（没有就建）。
    pub async fn home_session(&self) -> SessionId {
        home_session_of(self.state()).await
    }

    /// 往一个会话提交一条输入（`request_key` 持久去重）。`interject = true` 是网页的"插话"：
    /// 忙时并进当前 Run。
    pub async fn say_in(
        &self,
        session: &SessionId,
        text: &str,
        key: &str,
        interject: bool,
    ) -> Accepted {
        submit_in(self.state(), session.as_str(), text, key, interject).await
    }

    /// 往主会话说一句话（不插话）。返回 `(会话, run)`。
    pub async fn say(&self, text: &str, key: &str) -> (SessionId, RunId) {
        let session = self.home_session().await;
        let accepted = self.say_in(&session, text, key, false).await;
        (session, accepted.run)
    }

    /// 改 config.toml（热重载的测试用）。
    pub fn write_config(&self, config: &str) {
        write_config_at(&self.home, config);
    }

    pub async fn reload(&self) {
        crate::reload::reload(self.state())
            .await
            .expect("新配置装得上");
    }

    /// 停机（放锁）。数据目录留着。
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

    /// 等这条 run 的输入 submission 结算（`done` 或 `unanswered`，最多 20 秒），返回那条记录。
    /// `RunId` 是 run 首个输入 submission 的十进制 ID。
    pub async fn wait_run(&self, run: &RunId) -> SubmissionRecord {
        wait_run(&self.state().durable, run).await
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
        let dir = tempfile::tempdir().expect("临时数据目录");
        write_home(dir.path(), config, DEFAULT_ENV);
        Home { dir }
    }

    /// 之后在这个数据目录起的 app 是否自动起会话标题（见 [`GatewayBuilder::auto_title`]）。
    pub fn auto_title(&self, on: bool) {
        super::enable_auto_title(self.dir.path(), on);
    }

    /// 之后每次在这个数据目录起 app 都多挂这几个测试工具（[`super::Gate`]）。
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

    /// 起一台 app。**同一个数据目录**，再调一次就是"重启"。`llm` 同时当辅助调用的
    /// `LlmClient` 与 harness 的 `ModelStream`。
    pub async fn start(&self, llm: Arc<FakeLlm>) -> Gw {
        let running = start(StartOptions {
            home: self.dir.path().to_path_buf(),
            llm: Some(Arc::clone(&llm) as Arc<dyn LlmClient>),
            stream: Some(llm as Arc<dyn ModelStream>),
            memory_backend: None,
        })
        .await;
        Gw { running }
    }

    /// 停机之后单独打开 durable.db 读（同样要**先 stop**：Turso 对库文件持进程独占锁）。
    pub async fn open_durable(&self) -> komo_store::durable::TursoStorage {
        komo_store::durable::TursoStorage::open(self.dir.path())
            .await
            .expect("打开 durable.db")
    }
}

/// 一台起着的 app（`Home` 起的那一种）。
pub struct Gw {
    pub running: Running,
}

impl Gw {
    pub fn state(&self) -> &Arc<App> {
        &self.running.app
    }

    /// 开一个会话（落在默认 Agent 名下、来源 `web`：网页开支线对话那一种）。
    pub async fn open_session(&self) -> SessionId {
        let agent = self.state().snapshot().agent.default_bot.clone();
        let record = self
            .state()
            .durable
            .create_session(NewSession::new(agent).source(WEB_SOURCE))
            .await
            .expect("建得了会话");
        SessionId::from_raw(record.id)
    }

    /// 提交一条输入。
    pub async fn submit(&self, session: &SessionId, key: &str, text: &str) -> Accepted {
        submit_in(self.state(), session.as_str(), text, key, false).await
    }

    pub async fn run_detail(&self, run: &RunId) -> RunDetail {
        self.state()
            .durable
            .run_detail(run)
            .await
            .expect("读得到运行详情")
    }

    /// 这个 Session 的全部事件，按 seq。
    pub async fn events(&self, session: &SessionId) -> Vec<Event> {
        events_of(self.state(), session).await
    }

    /// 这个 Run 现在什么状态：由 submission / entry 拼，所以读详情。
    pub async fn db_state(&self, run: &RunId) -> RunState {
        self.run_detail(run).await.summary.state
    }

    pub async fn wait_db_state<F: Fn(RunState) -> bool>(
        &self,
        run: &RunId,
        done: F,
        what: &str,
    ) -> RunState {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut last = RunState::Queued;
        while std::time::Instant::now() < deadline {
            last = self.db_state(run).await;
            if done(last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("等了 20 秒 run {run} 还没到「{what}」，现在是 {last:?}");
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

    /// 待处理清单（两类一起，§7.5）。
    pub async fn interventions(&self) -> Vec<InterventionSummary> {
        self.state()
            .chats()
            .interventions(&InterventionListQuery::default())
            .await
            .expect("清单读得出")
    }

    /// 等清单里出现这条 Run 的介入（最多 20 秒）。
    pub async fn wait_intervention(&self, run: &RunId) -> InterventionSummary {
        wait_intervention_in(|| self.interventions(), run).await
    }

    /// 答复一条介入（§7.5）。结论写成协议里的字符串（`abandon` 等）。
    pub async fn answer(&self, handle: &str, verdict: &str) -> InterventionAnswerResponse {
        let verdict: InterventionVerdict =
            serde_json::from_value(serde_json::Value::String(verdict.to_owned()))
                .expect("结论是协议里有的");
        self.state()
            .chats()
            .answer_intervention(handle, verdict)
            .await
            .expect("答复得了")
    }

    /// 停机（放锁）。数据目录留着。
    pub async fn stop(self) {
        self.running.stop().await;
    }
}

// ---------------------------------------------------------------- 零碎

/// 往一个会话提交一条输入，同 `POST /v1/sessions/{id}/runs`：先挂看客（标题、聊天来源的内部输入回复都靠它），
/// 再 `submit_input`。`interject` 是网页的"插话"：忙时并进当前 Run，并举旗让前台正跑着的长 `bash` 提前转后台。
pub async fn submit_in(
    app: &Arc<App>,
    session: &str,
    text: &str,
    key: &str,
    interject: bool,
) -> Accepted {
    let mut input = InputRequest::new(text).request_id(key);
    if interject {
        input = input.when_busy(WhenBusy::Steer).interject(true);
    }
    crate::chat::watch::ensure(app.chats(), session);
    app.durable
        .submit_input(session, input)
        .await
        .expect("受理得了")
}

/// 默认 Agent 的主会话（没有就建）。
pub async fn home_session_of(app: &App) -> SessionId {
    let agent = app.snapshot().agent.default_bot.clone();
    let (record, _) = app.durable.main_session(&agent).await.expect("主会话");
    SessionId::from_raw(record.id)
}

/// 改 `home` 下的 config.toml，并把修改时间往后推（热重载的测试用）。
pub fn write_config_at(home: &Path, config: &str) {
    let path = home.join("config.toml");
    std::fs::write(&path, config).expect("写 config.toml");
    // mtime 的粒度可能是秒；把时间推一下，`changed_since` 才看得出来。
    let later = std::time::SystemTime::now() + Duration::from_secs(2);
    let _ = std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(later)));
}

/// `RunId`（首个输入 submission 的十进制 ID）→ submission。
fn submission_of(run: &RunId) -> SubmissionId {
    let raw: u64 = run
        .as_str()
        .parse()
        .unwrap_or_else(|_| panic!("{run} 不是 Durable 的 RunId（十进制 submission ID）"));
    SubmissionId::new(raw)
}

/// 一个 Session 的全部合成事件。
pub async fn events_of(app: &App, session: &SessionId) -> Vec<Event> {
    crate::chat::feed::backfill(&*app.durable.storage, session.as_str(), Seq(0))
        .await
        .expect("读得出事件")
}

/// 一个会话里受理过的输入 submission 数（排队的、并进别人 run 的都算一条）。
pub async fn inputs_of(app: &App, session: &str) -> usize {
    use komo_kernel::durable::SubmissionKind;
    use komo_kernel::durable::storage::{ConversationQuery, SubmissionQuery};
    let core = &app.durable;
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

/// 轮询 submission 状态直到结算（最多 20 秒）。
pub async fn wait_run(core: &DurableCore, run: &RunId) -> SubmissionRecord {
    use komo_kernel::durable::SubmissionStatus;
    let id = submission_of(run);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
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
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 等某条 Run 的介入出现在清单里（最多 20 秒）。
pub async fn wait_intervention_in<F, Fut>(list: F, run: &RunId) -> InterventionSummary
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Vec<InterventionSummary>>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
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
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

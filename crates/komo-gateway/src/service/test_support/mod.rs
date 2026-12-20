//! 集成测试用的一整台 Gateway：真数据目录、真 durable.db / aux.db、真 HTTP 监听；模型是替身。
//!
//! 用 [`super::start`] 而不是另起一套装配——验收要证的是**这条启动路径**本身对，
//! 而不是一条只在测试里存在的近似路径。
//!
//! 这个模块里的 `TestGateway` 是**单元测试**（`service::tests`）用的那一份；四个集成
//! 测试目标（chat / cron / memory / recovery）共用的那一套在 [`harness`] 里——它们原先
//! 各自抄了一份"真 Gateway + FakeLlm + 数据目录"，四份的差别只在各自特有的
//! 那几个助手上。

pub mod driver_stream;
pub mod harness;

pub use crate::app::bot::bot_files::{BotFiles, PROJECTION_HEADER};
pub use crate::app::chat::sessions::NewSession;
pub use crate::app::chat::sessions::agent_doc;
pub use crate::app::chat::sessions::runs::state_of_submission;
pub use crate::app::chat::submit::InputRequest;
pub use crate::app::memory::{Backend, BackendError, Fact, Page, Retain, Scopes};

pub(crate) fn scripted_stream(stream: &dyn komo_llm::ModelStream) -> bool {
    use std::any::TypeId;
    [
        TypeId::of::<harness::FakeLlm>(),
        TypeId::of::<driver_stream::DriverStream>(),
        TypeId::of::<driver_stream::RecordingStream>(),
    ]
    .contains(&stream.type_id())
}

use std::path::Path;
#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
use komo_kernel::protocol::config::{ConfigSnapshot, MemoryConfig, PathsConfig, StartOnly};
#[cfg(test)]
use komo_kernel::traits::LlmClient;
#[cfg(test)]
use komo_kernel::types::agent::{AgentConfig, AgentProfile};
#[cfg(test)]
use komo_kernel::types::model::{CatalogModel, ModelCatalog, ModelConfig};

#[cfg(test)]
use komo_llm::ModelStream;

#[cfg(test)]
use super::{Running, ServiceOptions, start};

/// 测试夹具默认 bot 的固定 UUIDv7。
pub const DEFAULT_BOT_ID: &str = "019a0000-0000-7000-8000-000000000001";

#[cfg(test)]
pub fn config_toml(extra: &str) -> String {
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

/// 一份手搭的快照（纯函数的测试用它，不落文件）。
#[cfg(test)]
pub fn sample_snapshot() -> ConfigSnapshot {
    let model = ModelConfig {
        provider: "responses".into(),
        base_url: "https://llm.example.com/v1".into(),
        model: "gpt-test".into(),
        api_key_env: "KOMO_LLM_API_KEY".into(),
        auth: None,
        effort: None,
        efforts: None,
        timeout_secs: 120,
        context_window: None,
        price: None,
    };
    ConfigSnapshot {
        execution: Default::default(),
        compaction: Default::default(),
        owner: Default::default(),
        start_only: StartOnly {
            data_dir: "/tmp/komo".into(),
            listen: "127.0.0.1:7777".into(),
            db_path: "/tmp/komo/state.db".into(),
            otlp_endpoint: None,
            web_dir: None,
            trusted_hosts: vec![],
            oidc: None,
            web_serve: true,
            push: Default::default(),
            telegram: None,
            hindsight: None,
        },
        model_catalog: ModelCatalog {
            entries: std::collections::BTreeMap::from([(
                "main".into(),
                CatalogModel::Completion {
                    name: "main".into(),
                    model_provider: None,
                    config: model.clone(),
                },
            )]),
        },
        model: model.clone(),
        memory: MemoryConfig {
            extract_idle_secs: 600,
        },
        agent: AgentConfig {
            default_bot: "assistant".into(),
            agents: std::collections::BTreeMap::from([(
                "assistant".into(),
                AgentProfile {
                    model: "main".into(),
                    ..AgentProfile::new("assistant")
                },
            )]),
        },
        mcp: Default::default(),
        paths: PathsConfig {
            sessions_dir: "/tmp/komo/sessions".into(),
            skill_dirs: vec![],
            runtime_dir: "/tmp/komo/runtime".into(),
            logs_dir: "/tmp/komo/logs".into(),
            workspaces_dir: "/tmp/komo/workspaces".into(),
        },
        credentials: Default::default(),
        loaded_at: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
        sources: vec![],
    }
}

/// 一台起着的 Gateway。
#[cfg(test)]
pub struct TestGateway {
    pub home: tempfile::TempDir,
    pub running: Running,
}

#[cfg(test)]
impl TestGateway {
    /// 默认配置；不注入模型（按配置造，用不到就不会被调用）。
    pub async fn start() -> TestGateway {
        TestGateway::boot(&config_toml(""), None, None).await
    }

    /// 配置自己给，不注入模型。
    pub async fn configured(config: &str) -> TestGateway {
        TestGateway::boot(config, None, None).await
    }

    /// 配置与模型替身自己给：`llm` 同时当 `LlmClient`（辅助调用）与 `ModelStream`（harness），
    /// 脚本与 `requests` / `turns()` 的观察口共用。
    pub async fn with(config: &str, llm: Arc<harness::FakeLlm>) -> TestGateway {
        TestGateway::boot(
            config,
            Some(Arc::clone(&llm) as Arc<dyn LlmClient>),
            Some(llm as Arc<dyn ModelStream>),
        )
        .await
    }

    async fn boot(
        config: &str,
        llm: Option<Arc<dyn LlmClient>>,
        stream: Option<Arc<dyn ModelStream>>,
    ) -> TestGateway {
        install_crypto();
        let home = tempfile::tempdir().expect("临时数据目录");
        write_home(home.path(), config);

        let running = start(ServiceOptions {
            home: Some(home.path().to_path_buf()),
            // 端口 0：内核挑一个空的，发现文件里写的是真实地址。
            listen: Some("127.0.0.1:0".into()),
            llm,
            stream,
            memory_backend: None,
            // 共享 skill 目录钉在临时数据目录上（§5.6）：测试不受这台机器上装过什么影响。
            shared_home: Some(home.path().to_path_buf()),
            telemetry: None,
        })
        .await
        .expect("Gateway 起得来");

        TestGateway { home, running }
    }

    /// 等这条 run 的输入 submission 结算（`done` 或 `unanswered`，最多 20 秒）。
    pub async fn wait_run(
        &self,
        run: &komo_kernel::types::ids::RunId,
    ) -> komo_kernel::durable::SubmissionRecord {
        harness::wait_run(self.state(), run).await
    }

    pub fn state(&self) -> &Arc<super::state::GatewayState> {
        &self.running.state
    }

    pub fn base_url(&self) -> &str {
        &self.running.base_url
    }

    pub fn token(&self) -> &str {
        &self.running.state.token
    }

    /// 改 config.toml（热重载的测试用）。
    pub fn write_config(&self, config: &str) {
        let path = self.home.path().join("config.toml");
        std::fs::write(&path, config).expect("写 config.toml");
        // mtime 的粒度可能是秒；把时间推一下，`changed_since` 才看得出来。
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        let _ = std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(later)));
    }

    /// 带上 Bearer 的一个 HTTP 客户端调用。
    pub async fn get(&self, path: &str) -> (u16, String) {
        self.request(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: serde_json::Value) -> (u16, String) {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, String) {
        let mut request = reqwest::Client::new()
            .request(method, format!("{}{path}", self.base_url()))
            .bearer_auth(self.token());
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("请求发得出去");
        let status = response.status().as_u16();
        (status, response.text().await.unwrap_or_default())
    }
}

#[cfg(test)]
fn write_home(home: &Path, config: &str) {
    std::fs::create_dir_all(home).expect("数据目录");
    std::fs::write(home.join("config.toml"), config).expect("写 config.toml");
    std::fs::write(
        home.join(".env"),
        "KOMO_LLM_API_KEY=test-key\nTELEGRAM_BOT_TOKEN=test-bot-token\n",
    )
    .expect("写 .env");
    if config.contains("default_bot =") && !home.join("bots/assistant/bot.toml").exists() {
        write_bot(home, "assistant", DEFAULT_BOT_ID, "assistant", "main", "");
    }
}

pub fn write_bot(home: &Path, dir: &str, id: &str, name: &str, model: &str, extra: &str) {
    let dir_path = home.join("bots").join(dir);
    std::fs::create_dir_all(&dir_path).expect("bot 目录");
    let text = format!("id = \"{id}\"\nname = \"{name}\"\nmodel = \"{model}\"\n{extra}");
    std::fs::write(dir_path.join("bot.toml"), text).expect("写 bot.toml");
}

/// reqwest 用 `rustls-no-provider`：provider 由 `komo` 的 `main` 装（§13.4）。测试进程
/// 里没有那个 `main`，所以这里装一次——**只装一次**，装第二次会失败。
#[cfg(test)]
pub fn install_crypto() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

// ---------------------------------------------------------------- 测试工具注入口
//
// 审批删掉之后（§7，2026-10-11），测试没有"默认 strict → shell 要问"这条路把一个 Run
// 停住。停法是一件测试专用的工具——按数据目录索引的一张表，装配时 `build_tools` 查一次，
// **表是空的时候什么都不挂**，生产路径上的工具目录一个不多：
//
// - [`Gate`]（工具名 `gate`）：进去之后**一直等**，直到测试放行——一个 Run 停在 `running`
//   上占着名额（次序、取消、并发的测试要的就是它）。

type ToolTable = std::sync::Mutex<
    Vec<(
        std::path::PathBuf,
        Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>>,
    )>,
>;

fn tool_table() -> &'static ToolTable {
    static TABLE: std::sync::OnceLock<ToolTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 下一次在 `home` 起 Gateway 时，多挂这几个工具。同一个 `home` 再装一次覆盖前一次。
pub fn install_test_tools(
    home: &std::path::Path,
    tools: Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>>,
) {
    let mut table = tool_table().lock().expect("测试工具表");
    table.retain(|(path, _)| path != home);
    table.push((home.to_path_buf(), tools));
}

/// 注入了模型替身的 Gateway 默认不起会话标题（多出来的那次请求会吃掉脚本里下一段）；
/// 测起标题本身的测试按数据目录打开它。装配时查一次，**没开过就是 false**，生产路径不受影响。
fn auto_title_homes() -> &'static std::sync::Mutex<Vec<std::path::PathBuf>> {
    static HOMES: std::sync::OnceLock<std::sync::Mutex<Vec<std::path::PathBuf>>> =
        std::sync::OnceLock::new();
    HOMES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 下一次在 `home` 起 Gateway 时打开 / 关闭自动起标题。
pub fn enable_auto_title(home: &std::path::Path, on: bool) {
    let mut homes = auto_title_homes().lock().expect("起标题开关表");
    homes.retain(|path| path != home);
    if on {
        homes.push(home.to_path_buf());
    }
}

pub(crate) fn auto_title_enabled(home: &std::path::Path) -> bool {
    auto_title_homes()
        .lock()
        .expect("起标题开关表")
        .iter()
        .any(|path| path == home)
}

/// 装配时的那一次查表。**没装过就是空的**。
pub(crate) fn test_tools(
    home: &std::path::Path,
) -> Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>> {
    tool_table()
        .lock()
        .expect("测试工具表")
        .iter()
        .find(|(path, _)| path == home)
        .map(|(_, tools)| tools.clone())
        .unwrap_or_default()
}

/// 测试工具的计划：一条"没有安全恢复办法"的调用——重启之后 `started` 而无结果
/// 的它只能停下来问人（§8.6），与一次真的外部写入同一个待遇。
fn test_plan(
    name: &str,
    args: serde_json::Value,
    ctx: &komo_kernel::types::tool::ToolContext,
) -> komo_kernel::types::plan::ExecutionPlan {
    use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode};
    ExecutionPlan {
        operation_id: komo_kernel::types::ids::OperationId::from_raw(format!(
            "op-{name}-{}",
            ctx.call
        )),
        source: ctx.source.clone(),
        tool: name.into(),
        operation: Operation::McpCall {
            server: "test".into(),
            tool: name.into(),
            read_only: false,
        },
        run: Some(ctx.run.clone()),
        tool_call: Some(ctx.call.clone()),
        args,
        cwd: Some(ctx.cwd.clone()),
        targets: vec![],
        versions: PlanVersions::default(),
        recovery: RecoveryMode::NoSafeRecovery,
    }
}

fn test_definition(name: &str, description: &str) -> komo_kernel::types::tool::ToolDefinition {
    komo_kernel::types::tool::ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters: serde_json::json!({ "type": "object" }),
    }
}

/// 一道门：`gate` 调用进去就等，直到 [`Gate::release`]。放行之后一直开着。
///
/// 等的时候认取消（`/cancel`、停机）：那时答 `Cancelled`，不让一次取消卡在测试的门上。
pub struct Gate {
    open: tokio::sync::watch::Sender<bool>,
    entered: tokio::sync::watch::Sender<usize>,
}

impl Gate {
    pub fn new() -> std::sync::Arc<Gate> {
        std::sync::Arc::new(Gate {
            open: tokio::sync::watch::Sender::new(false),
            entered: tokio::sync::watch::Sender::new(0),
        })
    }

    /// 当成工具挂上去（[`install_test_tools`]）。
    pub fn tool(self: &std::sync::Arc<Self>) -> std::sync::Arc<dyn komo_kernel::traits::Tool> {
        std::sync::Arc::new(GateTool(std::sync::Arc::clone(self)))
    }

    /// 放行：等着的、以后来的，都直接过去。
    pub fn release(&self) {
        self.open.send_replace(true);
    }

    /// 进过门几次（= `gate` 真的开始执行了几次）。
    pub fn entered(&self) -> usize {
        *self.entered.borrow()
    }

    /// 等到至少有 `n` 次进门（最多 20 秒）。
    pub async fn wait_entered(&self, n: usize) {
        let mut entered = self.entered.subscribe();
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            entered.wait_for(|count| *count >= n),
        )
        .await
        .unwrap_or_else(|_| panic!("等了 20 秒也没有第 {n} 次进门"))
        .expect("门还在");
    }
}

struct GateTool(std::sync::Arc<Gate>);

#[async_trait::async_trait]
impl komo_kernel::traits::Tool for GateTool {
    fn definition(&self) -> komo_kernel::types::tool::ToolDefinition {
        test_definition("gate", "测试用：等测试放行再返回")
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &komo_kernel::types::tool::ToolContext,
    ) -> Result<komo_kernel::types::plan::ExecutionPlan, komo_kernel::types::tool::ToolError> {
        Ok(test_plan("gate", args, ctx))
    }

    async fn execute(
        &self,
        _plan: komo_kernel::types::plan::ExecutionPlan,
        ctx: &komo_kernel::types::tool::ToolContext,
        _sink: &mut dyn komo_kernel::traits::OutputWriter,
    ) -> Result<komo_kernel::types::tool::ToolOutput, komo_kernel::types::tool::ToolError> {
        self.0.entered.send_modify(|count| *count += 1);
        let mut open = self.0.open.subscribe();
        // `CancelToken` 只能问不能等：一小拍一小拍地看。
        loop {
            if ctx.cancel.is_cancelled() {
                return Err(komo_kernel::types::tool::ToolError::Cancelled);
            }
            let tick = std::time::Duration::from_millis(20);
            if tokio::time::timeout(tick, open.wait_for(|open| *open))
                .await
                .is_ok()
            {
                break;
            }
        }
        Ok(komo_kernel::types::tool::ToolOutput {
            status: komo_kernel::types::refs::ToolResultStatus::Completed,
            result: serde_json::json!({ "gate": "open" }),
            exit_code: Some(0),
            artifacts: vec![],
            images: vec![],
            preview: Some("门开了".into()),
        })
    }
}

/// 集成测试造 / 改 / 触发定时用的入口（定时已并进 Automation，没有 HTTP 的 schedule 动词了；这三个直接走
/// 与 `automation create` 同一套 `schedule::build_job` / `store_job`，好让 Cron 的验收测试照旧摆各种 Job 形状）。
pub mod cron {
    use std::sync::Arc;

    use komo_kernel::cron::CronJob;
    use komo_kernel::protocol::http::{ManualCronRunResponse, ScheduleSpec};
    use komo_kernel::types::ids::{CronJobId, ItemId, uuid_v7_at};

    use crate::app::automation::schedule;
    use crate::service::state::GatewayState;

    /// 内置的定时（主动看看）：Gateway 启动时自己同步进 cron 表，不是测试建的。
    pub fn is_builtin(id: &CronJobId) -> bool {
        crate::app::bot::look_around::is_builtin_job(id.as_str())
    }

    /// 造一个定时（`item` 给了就关联那个 Item）。
    pub async fn add_job(
        state: &Arc<GatewayState>,
        title: &str,
        item: Option<ItemId>,
        spec: &ScheduleSpec,
    ) -> Result<CronJob, String> {
        let id = CronJobId::from_raw(uuid_v7_at(state.clock.now()).to_string());
        let job = schedule::build_job(state, id, item, title, None, None, spec)
            .map_err(|error| error.0.message)?;
        schedule::store_job(state, job, true)
            .await
            .map_err(|error| error.0.message)
    }

    /// 改一个定时：给出的字段才改；只改 `enabled` 不算改定义（版本不动）。
    pub async fn update_job(
        state: &Arc<GatewayState>,
        id: &CronJobId,
        spec: &ScheduleSpec,
    ) -> Result<CronJob, String> {
        let existing = state
            .cron
            .get(id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("没有这个定时：{id}"))?;
        let title = existing.name.clone();
        let item = existing.item.clone();
        let changed = schedule::changes_definition(spec);
        let job = schedule::build_job(state, id.clone(), item, &title, None, Some(existing), spec)
            .map_err(|error| error.0.message)?;
        schedule::store_job(state, job, changed)
            .await
            .map_err(|error| error.0.message)
    }

    /// 手动触发一次（不冒充计划触发）。
    pub async fn run_job(
        state: &Arc<GatewayState>,
        id: &CronJobId,
    ) -> Result<ManualCronRunResponse, String> {
        schedule::run_now(&state.app, id)
            .await
            .map_err(|error| error.0.message)
    }
}

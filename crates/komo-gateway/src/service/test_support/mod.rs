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

pub use komo_app::bot::bot_files::{BotFiles, PROJECTION_HEADER};
pub use komo_app::chat::sessions::NewSession;
pub use komo_app::chat::sessions::agent_doc;
pub use komo_app::chat::sessions::runs::state_of_submission;
pub use komo_app::chat::submit::InputRequest;
pub use komo_app::memory::{Backend, BackendError, Fact, Page, Retain, Scopes};

pub use komo_app::test_support::{
    DEFAULT_BOT_ID, Gate, enable_auto_title, install_test_tools, sample_snapshot, test_tools,
    write_bot,
};

pub(crate) fn scripted_stream(stream: &dyn komo_llm::ModelStream) -> bool {
    use std::any::TypeId;
    [
        TypeId::of::<harness::FakeLlm>(),
        TypeId::of::<driver_stream::DriverStream>(),
        TypeId::of::<driver_stream::RecordingStream>(),
    ]
    .contains(&stream.type_id())
}

#[cfg(test)]
use std::path::Path;
#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
use komo_kernel::traits::LlmClient;
#[cfg(test)]
use komo_llm::ModelStream;

#[cfg(test)]
use super::{Running, ServiceOptions, start};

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

/// reqwest 用 `rustls-no-provider`：provider 由 `komo` 的 `main` 装（§13.4）。测试进程
/// 里没有那个 `main`，所以这里装一次——**只装一次**，装第二次会失败。
#[cfg(test)]
pub fn install_crypto() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// 集成测试造 / 改 / 触发定时用的入口（定时已并进 Automation，没有 HTTP 的 schedule 动词了；这三个直接走
/// 与 `automation create` 同一套 `schedule::build_job` / `store_job`，好让 Cron 的验收测试照旧摆各种 Job 形状）。
pub mod cron {
    use std::sync::Arc;

    use komo_kernel::cron::CronJob;
    use komo_kernel::protocol::http::{ManualCronRunResponse, ScheduleSpec};
    use komo_kernel::types::ids::{CronJobId, ItemId, uuid_v7_at};

    use crate::service::state::GatewayState;
    use komo_app::automation::schedule;

    /// 内置的定时（主动看看）：Gateway 启动时自己同步进 cron 表，不是测试建的。
    pub fn is_builtin(id: &CronJobId) -> bool {
        komo_app::bot::look_around::is_builtin_job(id.as_str())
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

//! 这一组测试要的那一台 Gateway：共用件在
//! `komo_gateway::service::test_support::harness`（真数据目录、真 `service::start`、
//! 脚本化模型），这里只留 Cron 特有的那几个——扫一轮、把槽位拨到过去、读触发
//! 记录、停住一次触发。

#![allow(dead_code, unused_imports)]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use komo_kernel::cron::CronJob;
use komo_kernel::types::ids::{CronJobId, RunId};
use komo_kernel::types::turn::{LlmError, Round};

pub use komo_gateway::service::test_support::harness::*;

/// 一条 bash 调用：往计数文件里追加一行。**断言的是次数**（§14 最后一段）。
pub fn shell_append(
    n: u32,
    provider_id: &str,
    counter: &Path,
    what: &str,
) -> Result<Round, LlmError> {
    call_round(
        n,
        provider_id,
        "bash",
        serde_json::json!({
            "command": format!("printf '{what}\\n' >> {}", counter.display())
        }),
    )
}

/// 一次"结果不明"的调用（测试工具 `unsure`）：Run 当场停在 `verify` 上等人核对
/// （§7.5）——审批删掉之后（§7），"一次触发一直没结束"靠的就是它。
pub fn unsure_round(n: u32, provider_id: &str) -> Result<Round, LlmError> {
    call_round(n, provider_id, "unsure", serde_json::json!({}))
}

/// 一次 `gate` 调用（测试工具，门不开就一直等）：Durable 里"一次触发一直没结束"靠它——
/// 新语义没有停在等人核对上的 `waiting`（见 `durable/firing.rs`）。
pub fn gate_round(n: u32, provider_id: &str) -> Result<Round, LlmError> {
    call_round(n, provider_id, "gate", serde_json::json!({}))
}

/// 计数文件里有几行 = 副作用发生了几次。
pub fn lines(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// 定时清单，按旧 `GET /v1/cron` 的形状摆：`jobs` 与按 `job` 对齐的运行面。
pub struct CronList {
    pub jobs: Vec<CronJob>,
    pub status: Vec<CronJobStatus>,
}

/// 一个定时的运行面：下一次，上一次。
pub struct CronJobStatus {
    pub job: CronJobId,
    pub next_run_at: Option<jiff::Timestamp>,
    pub last: Option<komo_kernel::cron::CronFiring>,
}

/// 旧 `POST /v1/cron` 的请求体 → 定时的标题与 [`komo_kernel::protocol::ScheduleSpec`]：`name` 是标题，其余是
/// 规格的字段。空的 `prompt`（命令任务那时写的空串）不给。
/// 规格本身解析不了（拼错的枚举值等）返回 `Err(说明)`，同 HTTP 那条路当场 400。
pub fn create_body(
    old: serde_json::Value,
) -> Result<(String, komo_kernel::protocol::ScheduleSpec), String> {
    let mut spec = old;
    let name = spec
        .as_object_mut()
        .and_then(|map| map.remove("name"))
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_else(|| "定时".to_owned());
    if spec.get("prompt").and_then(|p| p.as_str()) == Some("") {
        spec.as_object_mut().unwrap().remove("prompt");
    }
    serde_json::from_value(spec)
        .map(|spec| (name, spec))
        .map_err(|error| error.to_string())
}

/// 旧 `PATCH /v1/cron/{id}` 的请求体 → 规格（`status` 是 `enabled`）。
pub fn schedule_body(old: serde_json::Value) -> komo_kernel::protocol::ScheduleSpec {
    let mut spec = old;
    if let Some(status) = spec.as_object_mut().and_then(|map| map.remove("status")) {
        spec["enabled"] = serde_json::json!(status == "active");
    }
    serde_json::from_value(spec).expect("合法的定时规格")
}

/// Cron 特有的那几个动作。挂在共用的 [`Gw`] 上，测试照旧写 `gw.tick()`。
#[async_trait]
pub trait CronOps {
    async fn add_job(&self, body: serde_json::Value) -> CronJob;
    /// 旧 `POST /v1/cron`：成功时正文是那个 `CronJob` 的 JSON。
    async fn post_cron(&self, body: serde_json::Value) -> (u16, String);
    /// 旧 `PATCH /v1/cron/{id}`：成功时正文是改完的 `CronJob` 的 JSON。
    async fn patch_cron(&self, id: &CronJobId, body: serde_json::Value) -> (u16, String);
    /// 旧 `POST /v1/cron/{id}/run`：成功时正文是 `ManualCronRunResponse` 的 JSON。
    async fn run_cron(&self, id: &CronJobId) -> (u16, String);
    async fn cron_list(&self) -> CronList;
    async fn job(&self, id: &CronJobId) -> CronJob;
    async fn firings(&self, id: &CronJobId) -> Vec<komo_kernel::cron::CronFiring>;
    async fn make_due(&self, id: &CronJobId);
    async fn tick(&self) -> komo_runtime::scheduler::CronTick;
}

#[async_trait]
impl CronOps for Gw {
    /// 造一个定时，`schedule` 按 UTC。
    async fn add_job(&self, body: serde_json::Value) -> CronJob {
        let (status, text) = self.post_cron(body).await;
        assert_eq!(status, 200, "{text}");
        serde_json::from_str(&text).expect("cron job")
    }

    async fn post_cron(&self, body: serde_json::Value) -> (u16, String) {
        let (title, spec) = match create_body(body) {
            Ok(parsed) => parsed,
            Err(message) => return (400, message),
        };
        match komo_gateway::service::test_support::cron::add_job(self.state(), &title, None, &spec)
            .await
        {
            Ok(job) => (200, serde_json::to_string(&job).unwrap()),
            Err(message) => (400, message),
        }
    }

    async fn patch_cron(&self, id: &CronJobId, body: serde_json::Value) -> (u16, String) {
        match komo_gateway::service::test_support::cron::update_job(
            self.state(),
            id,
            &schedule_body(body),
        )
        .await
        {
            Ok(job) => (200, serde_json::to_string(&job).unwrap()),
            Err(message) => (400, message),
        }
    }

    async fn run_cron(&self, id: &CronJobId) -> (u16, String) {
        match komo_gateway::service::test_support::cron::run_job(self.state(), id).await {
            Ok(fired) => (200, serde_json::to_string(&fired).unwrap()),
            Err(message) => (400, message),
        }
    }

    async fn cron_list(&self) -> CronList {
        // 只列测试自己建的：内置的主动看看（启动时同步进 cron 表）不算。
        let jobs: Vec<CronJob> = self
            .state()
            .cron
            .list()
            .await
            .expect("读得出")
            .into_iter()
            .filter(|job| !komo_gateway::service::test_support::cron::is_builtin(&job.id))
            .collect();
        let mut status = Vec::new();
        for job in &jobs {
            let last = self
                .state()
                .cron
                .firings(&job.id, 1)
                .await
                .expect("读得出")
                .into_iter()
                .next();
            status.push(CronJobStatus {
                job: job.id.clone(),
                next_run_at: job.next_run_at,
                last,
            });
        }
        CronList { jobs, status }
    }

    async fn job(&self, id: &CronJobId) -> CronJob {
        self.cron_list()
            .await
            .jobs
            .into_iter()
            .find(|job| &job.id == id)
            .expect("这个 Job 还在")
    }

    async fn firings(&self, id: &CronJobId) -> Vec<komo_kernel::cron::CronFiring> {
        self.state().cron.firings(id, 50).await.expect("读得出")
    }

    /// 把一个 Job 的槽位拨到过去，再扫一轮——"到点了"在测试里就是这个意思。
    ///
    /// 走 `advance` 而不是 `put`：**推进槽位不是定义变更**，用 `put` 会让版本 +1（§10）。
    async fn make_due(&self, id: &CronJobId) {
        let job = self.job(id).await;
        self.state()
            .cron
            .advance(
                id,
                Some(jiff::Timestamp::now() - jiff::SignedDuration::from_secs(1)),
                job.status,
                None,
            )
            .await
            .expect("拨得动");
    }

    /// 扫一轮 Cron，并**像生产那样**给投出去的每一次触发挂上盯梢
    /// （`service::spawn_background` 里那两行）。
    async fn tick(&self) -> komo_runtime::scheduler::CronTick {
        let tick = self.state().cron_scheduler().tick().await.expect("扫得动");
        self.state().watch_fired(&tick.fired).await;
        tick
    }
}

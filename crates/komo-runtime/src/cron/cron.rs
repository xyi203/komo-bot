//! Cron 到期检查（§10）。
//!
//! 「Cron Scheduler 只负责产生 Run」——所以这个文件到把触发交给 [`CronTarget`] 为止就结束了：
//! 到期 → 重叠判定 → `claim_firing` 占位 → 交给目标 → 推进下一个槽位。**执行是 harness 的事**，
//! 这里不碰。
//!
//! 三条默认行为各是下面的一段：
//!
//! - 唯一键 `job_id + scheduled_at_utc` 防止同一计划时间重复创建运行——由
//!   [`CronRepo::claim_firing`] 答，`false` 就是别人（或上一次启动）已经占过了。
//! - 上一次仍未结束时按 [`OverlapPolicy`] 跳过并**记录原因**。
//! - 停机期间错过的触发**不集中补跑**：推进槽位时从 `now` 往后找，中间那些槽位就此
//!   过去——而"停机前已经持久创建、尚未完成的 Cron Run"是 harness 恢复的事，不在这里。

use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::cron::{CronFiring, CronJob, FiringStatus, JobStatus, OverlapPolicy, Trigger};
use komo_kernel::traits::{Clock, CronRepo, RepoError, ZoneResolver};
use komo_kernel::types::ids::{CronJobId, RequestKey, RunId, SessionId};
use komo_kernel::types::model::ModelConfig;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CronError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    /// 触发目标（`CronTarget`）自己报的错：Durable 侧建会话 / 受理 / 跑命令失败。
    #[error("{0}")]
    Target(String),
}

/// 一次触发要交给 [`CronTarget`] 的东西。Session ID 与请求键由调度器**先分配并写进触发记录**
/// （`claim_firing`），再交给目标：目标据此做到重启幂等——同一个 Session 已经建过就不再建。
#[derive(Debug, Clone)]
pub struct FireSpec {
    pub job: CronJob,
    /// 预先分配的 Session ID。
    pub session: SessionId,
    /// 请求幂等键：定时触发是 `cron:{job}:{slot}`，手动 run 是 `cron-manual:{job}:{时刻}`。
    pub request_key: RequestKey,
    /// 这一次用的完整模型配置（§10：Job 的覆盖整份用，没有覆盖就是当前主模型快照；
    /// Job 的 effort 已经盖在上面）。
    pub model: ModelConfig,
    /// 计划时间；手动 run 没有。
    pub slot: Option<Timestamp>,
    pub at: Timestamp,
    /// 条件等待到了截止时刻、预检仍没通过：触发时带「到截止时间仍未满足」的抬头。
    pub deadline: bool,
}

/// 目标受理了触发之后给回的指代。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiredRef {
    pub run: RunId,
    /// 同一请求键的原 Run（重发）。
    pub deduplicated: bool,
}

/// 触发交给谁：调度器只负责「到期 → 重叠判定 → 占位 → 投出」，投到哪里由它决定。
///
/// 实现在 gateway（`service::durable::cron`）：一次 engine 提交建会话并受理。
#[async_trait]
pub trait CronTarget: Send + Sync {
    /// 一次定时触发。
    async fn fire(&self, spec: FireSpec) -> Result<FiredRef, CronError>;

    /// 手动触发（`POST /v1/automations/{id}/run`）：不写触发记录，由调用方保证（`spec.slot` 为 `None`）。
    async fn run_now(&self, spec: FireSpec) -> Result<FiredRef, CronError> {
        self.fire(spec).await
    }

    /// 预检（不调模型）：返回 `Some(原因)` 就跳过这一槽并留痕。默认不跳。Gateway 用它让主动看看
    /// 在没有新东西时不起轮次（`docs/redesign-product.md` §2 第 4 点）。只在计划触发时问，手动
    /// `run` 不问。
    async fn precheck(&self, _job: &CronJob, _now: Timestamp) -> Result<Option<String>, CronError> {
        Ok(None)
    }

    /// 这个 Job 上一次触发还没结束吗（重叠判定）：按 submission 的结算状态判。
    async fn has_unfinished(&self, jobs: &dyn CronRepo, job: &CronJobId)
    -> Result<bool, CronError>;
}

/// 定时触发的请求键。
///
/// `Timestamp` 的 Display 是 RFC 3339（UTC、小数秒去尾零），与换 jiff 之前
/// `time` 的 `Rfc3339` 逐字节相同——键是幂等去重的依据，格式不能变。
pub fn firing_key(job: &CronJobId, slot: Timestamp) -> RequestKey {
    RequestKey::new(format!("cron:{job}:{slot}"))
}

/// 没有 Job 级覆盖时用主模型；Job 的 effort 盖在上面（§10）。
pub fn model_for(job: &CronJob, main: &ModelConfig) -> ModelConfig {
    let mut model = job.model.clone().unwrap_or_else(|| main.clone());
    if let Some(effort) = &job.effort {
        model.effort = Some(effort.clone());
    }
    model
}

/// 一次真的投出去了的触发。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fired {
    pub job: CronJobId,
    pub job_version: u64,
    pub run: RunId,
    pub session: SessionId,
    pub scheduled_at: Timestamp,
    /// 账本说这是同一请求键的原 Run（重发）——重启后补跑时会看到。
    pub deduplicated: bool,
}

/// 一次没有投出去的触发，以及原因。**原因要记下来**（§10）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub job: CronJobId,
    pub scheduled_at: Option<Timestamp>,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// 上一次触发还没结束（含等待重试或结果核对）。
    Overlap,
    /// 这个计划时间已经有一条触发记录了。
    AlreadyFired,
    /// 触发器解析不了 / 算不出下一槽。**不致命**：跳过它，别的 Job 照跑。
    Schedule(String),
    /// 这一槽错过得太久了——超过这个 Job 自己的间隔（§10：停机期间错过的触发不集中
    /// 补跑）。
    TooLate,
    /// 触发目标没能投出去（Durable：建会话 / 受理 / 跑命令失败）。这一槽记成 `error`，
    /// 别的 Job 照跑。
    Failed(String),
    /// 预检说这一槽不必跑（[`CronTarget::precheck`]），带它的理由。
    Precheck(String),
    /// 预检自己没跑成。这一槽记成 `error`，别的 Job 照跑。
    PrecheckFailed(String),
}

impl SkipReason {
    /// 写进触发记录的那句话。**跳过要留痕**（§10），所以它不是一句"跳过了"，而是
    /// 说得出为什么。
    pub fn note(&self) -> String {
        match self {
            SkipReason::Overlap => "上一次触发还没结束（含等待重试或结果核对）".into(),
            SkipReason::AlreadyFired => "这个计划时间已经有一条触发记录了".into(),
            SkipReason::Schedule(reason) => format!("算不出槽位：{reason}"),
            SkipReason::TooLate => "错过得超过这个 Job 自己的间隔，不补跑".into(),
            SkipReason::Failed(reason) => format!("触发没投成：{reason}"),
            SkipReason::Precheck(reason) => format!("预检：{reason}"),
            SkipReason::PrecheckFailed(reason) => format!("预检没跑成：{reason}"),
        }
    }
}

/// 一次扫描的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CronTick {
    pub fired: Vec<Fired>,
    pub skipped: Vec<Skipped>,
}

pub struct CronScheduler {
    jobs: Arc<dyn CronRepo>,
    target: Arc<dyn CronTarget>,
    clock: Arc<dyn Clock>,
    zones: Arc<dyn ZoneResolver>,
    /// 没有 Job 级覆盖时用的模型配置快照（§10：覆盖按完整模型配置解析）。
    model: ModelConfig,
}

impl std::fmt::Debug for CronScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CronScheduler")
            .field("model", &self.model.model)
            .finish()
    }
}

impl CronScheduler {
    pub fn new(
        jobs: Arc<dyn CronRepo>,
        target: Arc<dyn CronTarget>,
        clock: Arc<dyn Clock>,
        zones: Arc<dyn ZoneResolver>,
        model: ModelConfig,
    ) -> Self {
        CronScheduler {
            jobs,
            target,
            clock,
            zones,
            model,
        }
    }

    /// 到期的都过一遍。
    ///
    /// 判定（迟到、重叠、预检）只读，按 [`DECIDE_CONCURRENCY`] 有限并发：预检是外部命令，最长要跑到
    /// 超时，串行时一个慢预检会拖住同一拍里所有别的 Job，并让下一拍整体推迟（每分钟一次的条件等待因此
    /// 一直迟到、一直被跳过）。落库与触发（claim、投递、推进槽位）仍然一个一个来，谁先判定完谁先做。
    pub async fn tick(&self) -> Result<CronTick, CronError> {
        use futures_util::StreamExt;

        let now = self.clock.now();
        let mut tick = CronTick::default();
        let mut decided = futures_util::stream::iter(self.jobs.due(now).await?)
            .map(|job| async move {
                let verdict = self.decide(&job, now).await;
                (job, verdict)
            })
            .buffer_unordered(DECIDE_CONCURRENCY);
        while let Some((job, verdict)) = decided.next().await {
            match self.act(job, verdict?, now).await? {
                Outcome::Fired(fired) => tick.fired.push(fired),
                Outcome::Skipped(skipped) => tick.skipped.push(skipped),
            }
        }
        Ok(tick)
    }

    /// 手动触发（`POST /v1/automations/{id}/run`）。
    ///
    /// §10：「手动 run 使用独立请求幂等键，**不冒充定时触发**」——所以它既不写
    /// `cron_firings`，也不推进槽位，键里带一个此刻的时间戳。
    pub async fn run_now(&self, job: &CronJobId) -> Result<Option<Fired>, CronError> {
        let Some(job) = self.jobs.get(job).await? else {
            return Ok(None);
        };
        let now = self.clock.now();
        let session = SessionId::new_at(now);
        let key = RequestKey::new(format!("cron-manual:{}:{now}", job.id));
        let fired = self
            .target
            .run_now(self.spec(&job, session.clone(), key, None, now, false))
            .await?;
        Ok(Some(Fired {
            job: job.id.clone(),
            job_version: job.version,
            run: fired.run,
            session,
            scheduled_at: now,
            deduplicated: fired.deduplicated,
        }))
    }

    /// 这一槽跑不跑：只读（迟到、重叠、预检），不落库，所以能并发。
    async fn decide(&self, job: &CronJob, now: Timestamp) -> Result<Verdict, CronError> {
        let Some(slot) = job.next_run_at else {
            return Ok(Verdict::NoSlot);
        };
        let skip = |reason| Ok(Verdict::Skip { slot, reason });

        // 「停机期间错过的触发不集中补跑」（§10）。**超过这个 Job 自己的间隔**就不补跑：
        // 每分钟的 Job 迟到两分钟已经没有意义，每月一次的 Job 迟到一天照跑，一个全局的
        // 宽限期对两端一定有一端是错的。
        // 条件等待（`--once`）不按迟到跳：它每一槽只是查一次条件，晚查没有副作用，跳了反而一直查不到；
        // 它的截止那一槽是调度器自己排的（`CronJob::advance`），更不能跳。
        let deadline = job.is_deadline_slot(slot);
        if !job.once && job.slot_missed_by_too_much(slot, now, self.zones.as_ref()) {
            tracing::info!(job = %job.id, scheduled_at = %slot, "这一槽错过太久了，不补跑");
            return skip(SkipReason::TooLate);
        }

        // 「同一 Job 上一次仍未结束（含等待重试或结果核对）时，跳过本次并记录
        // 原因」。
        if job.overlap == OverlapPolicy::Skip
            && self
                .target
                .has_unfinished(self.jobs.as_ref(), &job.id)
                .await?
        {
            tracing::info!(job = %job.id, scheduled_at = %slot, "上一次触发还没结束，跳过本次");
            return skip(SkipReason::Overlap);
        }

        // 截止那一槽：预检这时通过了就当条件满足；没通过、或没跑成，都带抬头触发这最后一次，
        // 不再记成跳过（到截止还没动静本身就是要告诉人的事）。
        match self.target.precheck(job, now).await {
            Ok(None) => Ok(Verdict::Fire {
                slot,
                deadline: false,
            }),
            Ok(Some(_)) | Err(CronError::Target(_)) if deadline => {
                Ok(Verdict::Fire { slot, deadline })
            }
            Ok(Some(reason)) => {
                tracing::info!(job = %job.id, scheduled_at = %slot, %reason, "预检说这一槽不必跑");
                skip(SkipReason::Precheck(reason))
            }
            // 预检自己没跑成（命令不存在、超时）：记成 error，不装作「不必跑」，也不拖住别的 Job。
            Err(CronError::Target(reason)) => {
                tracing::warn!(job = %job.id, scheduled_at = %slot, %reason, "预检没跑成");
                skip(SkipReason::PrecheckFailed(reason))
            }
            Err(other) => Err(other),
        }
    }

    /// 按判定落库、触发（串行）。
    async fn act(
        &self,
        mut job: CronJob,
        verdict: Verdict,
        now: Timestamp,
    ) -> Result<Outcome, CronError> {
        let (slot, deadline) = match verdict {
            Verdict::NoSlot => {
                return Ok(Outcome::Skipped(Skipped {
                    job: job.id.clone(),
                    scheduled_at: None,
                    reason: SkipReason::Schedule("没有下一个槽位".into()),
                }));
            }
            Verdict::Skip { slot, reason } => return self.skip(job, slot, now, reason).await,
            Verdict::Fire { slot, deadline } => (slot, deadline),
        };

        // Session ID 先分配、随占位一起写进触发记录：目标（Durable）据它做到重启幂等，
        // 崩在"占位之后、建会话之前 / 之后、回写 Run 之前"都能按同一个 ID 补上。
        let session = SessionId::new_at(now);

        // 唯一键 `job_id + scheduled_at_utc`：已经存在就**不重复创建运行**。
        if !self
            .jobs
            .claim_firing(CronFiring {
                session: Some(session.clone()),
                ..CronFiring::claimed(&job, slot)
            })
            .await?
        {
            tracing::info!(job = %job.id, scheduled_at = %slot, "这个计划时间已经有触发记录了");
            // 这一条**不重写那行触发记录**：那一槽归别人（或上一次启动）了，把它盖成
            // "skipped" 会把一条真的跑过的历史抹掉。那一槽已经触发过，条件等待就此结束。
            self.advance(&mut job, slot, now, true).await?;
            return Ok(Outcome::Skipped(Skipped {
                job: job.id.clone(),
                scheduled_at: Some(slot),
                reason: SkipReason::AlreadyFired,
            }));
        }

        let key = firing_key(&job.id, slot);
        let fired = match self
            .target
            .fire(self.spec(&job, session.clone(), key, Some(slot), now, deadline))
            .await
        {
            Ok(fired) => fired,
            // 目标自己报的错：这一槽记成 error、推进槽位，别让一个 Job 的
            // 失败拖住同一拍里的别的 Job。仓库错误照旧往上抛。
            Err(CronError::Target(reason)) => {
                tracing::warn!(job = %job.id, scheduled_at = %slot, %reason, "触发没投成");
                let _ = self
                    .jobs
                    .update_firing(CronFiring {
                        session: Some(session),
                        status: FiringStatus::Error,
                        error: Some(reason.clone()),
                        ..CronFiring::claimed(&job, slot)
                    })
                    .await?;
                // 没投成不算触发过：条件等待下一槽接着查（截止那一槽除外，见 `advance`）。
                self.advance(&mut job, slot, now, false).await?;
                return Ok(Outcome::Skipped(Skipped {
                    job: job.id.clone(),
                    scheduled_at: Some(slot),
                    reason: SkipReason::Failed(reason),
                }));
            }
            Err(other) => return Err(other),
        };
        let (run, deduplicated) = (fired.run, fired.deduplicated);

        // 触发记录补上它产生的 Session / Run——「据此可以补完尚未写入的触发输入」。
        let recorded = CronFiring {
            session: Some(session.clone()),
            run: Some(run.clone()),
            status: FiringStatus::Queued,
            ..CronFiring::claimed(&job, slot)
        };
        // 补字段走 `update_firing`：`claim_firing` 的 `false` 同时是"别人抢走了"的
        // 意思，用它兼做更新就分不清两件相反的事。
        let _ = self.jobs.update_firing(recorded).await?;

        let job_version = job.version;
        self.advance(&mut job, slot, now, true).await?;

        tracing::info!(job = %job.id, run = %run, session = %session, scheduled_at = %slot, "定时任务已入队");
        Ok(Outcome::Fired(Fired {
            job: job.id.clone(),
            job_version,
            run,
            session,
            scheduled_at: slot,
            deduplicated,
        }))
    }

    /// 跳过这一槽，**并留痕**（§10：「跳过本次并记录原因」）。
    ///
    /// 留痕的地方是 `cron_firings` 自己：一条 `skipped` 的触发记录。记在 `last_error`
    /// 上是不行的——那一列是"触发 / 配置层面的问题"，下一次成功触发就会把它清掉，而
    /// "昨天那一槽被跳过了"是一条历史，不是一个当前状态。
    async fn skip(
        &self,
        mut job: CronJob,
        slot: Timestamp,
        now: Timestamp,
        reason: SkipReason,
    ) -> Result<Outcome, CronError> {
        let note = reason.note();
        let mut firing = CronFiring::skipped(&job, slot, note);
        if matches!(reason, SkipReason::PrecheckFailed(_)) {
            firing.status = FiringStatus::Error;
        }
        if !self.jobs.claim_firing(firing.clone()).await? {
            // 这一槽已经有记录了（重叠判定与 claim 之间还有别人）——那条记录是权威。
            let _ = self.jobs.update_firing(firing).await?;
        }
        // 跳过不是触发：条件等待（`--once`）预检没过要留着下一槽再查，不能在这里结束。
        self.advance(&mut job, slot, now, false).await?;
        Ok(Outcome::Skipped(Skipped {
            job: job.id.clone(),
            scheduled_at: Some(slot),
            reason,
        }))
    }

    /// 更新本次触发的状态（§10 流程的最后一步）。
    ///
    /// `waiting` 既不是跑成也不是失败：那是任务在**问**。调用方按 `NotifyPolicy` 决定
    /// 投不投，这里只负责让它在 `GET /v1/automations` 上看得见。
    pub async fn settle(
        &self,
        job: &CronJobId,
        scheduled_at: Timestamp,
        status: FiringStatus,
        error: Option<String>,
    ) -> Result<bool, CronError> {
        let Some(stored) = self.jobs.get(job).await? else {
            return Ok(false);
        };
        let existing = self
            .jobs
            .firings(job, u32::MAX)
            .await?
            .into_iter()
            .find(|firing| firing.scheduled_at == scheduled_at);
        let Some(firing) = existing else {
            // 手动 run 没有触发记录，这是正常的（§10：不冒充定时触发）。
            let _ = stored;
            return Ok(false);
        };
        Ok(self
            .jobs
            .update_firing(CronFiring {
                status,
                error,
                ..firing
            })
            .await?)
    }

    fn spec(
        &self,
        job: &CronJob,
        session: SessionId,
        request_key: RequestKey,
        slot: Option<Timestamp>,
        now: Timestamp,
        deadline: bool,
    ) -> FireSpec {
        FireSpec {
            job: job.clone(),
            session,
            request_key,
            // §10：Job 可指定自己的主模型与 effort，**按完整模型配置解析**，不影响记忆整理
            // 或向量模型。所以这里要么整份用 Job 的，要么整份用当前主模型的。
            model: model_for(job, &self.model),
            slot,
            at: now,
            deadline,
        }
    }

    /// 推进到下一个槽位并落库。
    ///
    /// 走 [`CronRepo::advance`] 而不是 `put`：推进槽位不是定义变更，**版本一个字都不能
    /// 动**——`put` 会递增版本，而版本说的是"定义改过几次"（§10），触发一次不是改一次定义。
    ///
    /// 一次性触发在这里**完成**（§10：`@at` 是一次性，claim 时完成）；算不出下一槽的
    /// Job 把原因写进 `last_error` 并留在清单里——安静地再也不响是最糟的结果。
    ///
    /// 写回走 [`CronRepo::advance_from`]：`job` 是这一拍开头读到的快照，触发期间（命令型 Job
    /// 要等命令跑完）操作者暂停或改了时间，库里已经是新的状态，不能拿旧快照盖回去。
    ///
    /// `fired`：这一槽真的触发过（投出去了，或别人已经占了这一槽）。条件等待只在触发过、
    /// 或者这一槽就是截止槽时结束；预检没过、重叠、投递失败都留着下一槽再查——否则第一次
    /// 预检不通过就把整个等待结束了。截止槽不管结果都结束：`CronJob::advance` 会把截止后的
    /// 槽位再钳回 `until`，不在这里收住就会在截止槽上原地打转。
    async fn advance(
        &self,
        job: &mut CronJob,
        slot: Timestamp,
        now: Timestamp,
        fired: bool,
    ) -> Result<(), CronError> {
        let seen = job.seen();
        let once_ends = job.once && (fired || job.is_deadline_slot(slot));
        if matches!(job.trigger, Trigger::At { .. }) || once_ends {
            job.status = JobStatus::Done;
            job.next_run_at = None;
        } else if let Err(error) = job.advance(now, self.zones.as_ref()) {
            // `CronJob::advance` 已经把 next_run_at 清空、把原因写进 last_error 了。
            tracing::warn!(job = %job.id, error = %error, "算不出下一个槽位");
        }
        let written = self
            .jobs
            .advance_from(
                &job.id,
                seen,
                job.next_run_at,
                job.status,
                job.last_error.clone(),
            )
            .await?;
        if !written {
            tracing::info!(job = %job.id, "触发期间定时被改过，保留改后的状态，不推进");
        }
        Ok(())
    }
}

enum Outcome {
    Fired(Fired),
    Skipped(Skipped),
}

/// [`CronScheduler::decide`] 的结论。
enum Verdict {
    NoSlot,
    Skip { slot: Timestamp, reason: SkipReason },
    Fire { slot: Timestamp, deadline: bool },
}

/// 一拍里同时判定（主要是跑预检命令）的 Job 数：个人电脑上够用，又不至于一下起一堆子进程。
const DECIDE_CONCURRENCY: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::cron::{TimeZone, next_occurrence, parse_schedule};
    use komo_kernel::test_support::{MemCronRepo, TestClock};
    use komo_kernel::types::ids::CronJobId;

    use crate::cron::JiffZoneResolver;

    const NOW: Timestamp = jiff::Timestamp::constant(1789459200, 0) /* 2026-09-15T08:00:00Z */;

    fn model() -> ModelConfig {
        komo_kernel::test_support::sample_model()
    }

    fn job(id: &str, next_run_at: Option<Timestamp>) -> CronJob {
        CronJob {
            id: CronJobId::from_raw(id),
            name: "morning-summary".into(),
            version: 1,
            trigger: Trigger::Cron {
                expr: "0 9 * * *".into(),
                tz: TimeZone::new("Asia/Shanghai"),
            },
            prompt: "整理今天的技术动态".into(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at,
            last_error: None,
            item: None,
            once: false,
            until: None,
            wake: None,
            bot: None,
        }
    }

    /// 记下每次触发的目标：编号造 Run；`unfinished` 里的 Job 报"上一次还没结束"。
    #[derive(Default)]
    struct RecordingTarget {
        fired: std::sync::Mutex<Vec<FireSpec>>,
        unfinished: std::sync::Mutex<Vec<CronJobId>>,
        /// 预检说"没有新东西"的 Job。
        quiet: std::sync::Mutex<Vec<CronJobId>>,
        /// 预检卡住、等 `release` 才放行（通过）的 Job：模拟一个慢的外部命令。
        blocked: std::sync::Mutex<Vec<CronJobId>>,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl CronTarget for RecordingTarget {
        async fn fire(&self, spec: FireSpec) -> Result<FiredRef, CronError> {
            let mut fired = self.fired.lock().unwrap();
            fired.push(spec);
            Ok(FiredRef {
                run: RunId::from_raw(format!("run-{}", fired.len())),
                deduplicated: false,
            })
        }

        async fn has_unfinished(
            &self,
            _jobs: &dyn CronRepo,
            job: &CronJobId,
        ) -> Result<bool, CronError> {
            Ok(self.unfinished.lock().unwrap().contains(job))
        }

        async fn precheck(
            &self,
            job: &CronJob,
            _now: Timestamp,
        ) -> Result<Option<String>, CronError> {
            if self.blocked.lock().unwrap().contains(&job.id) {
                self.release.notified().await;
                return Ok(None);
            }
            Ok(self
                .quiet
                .lock()
                .unwrap()
                .contains(&job.id)
                .then(|| "没有新东西".to_owned()))
        }
    }

    struct Harness {
        jobs: Arc<MemCronRepo>,
        target: Arc<RecordingTarget>,
        clock: TestClock,
        scheduler: CronScheduler,
    }

    fn harness() -> Harness {
        let jobs = Arc::new(MemCronRepo::new());
        let clock = TestClock::at(NOW);
        let target = Arc::new(RecordingTarget::default());
        let scheduler = CronScheduler::new(
            Arc::clone(&jobs) as Arc<dyn CronRepo>,
            Arc::clone(&target) as Arc<dyn CronTarget>,
            Arc::new(clock.clone()),
            Arc::new(JiffZoneResolver::new()),
            model(),
        );
        Harness {
            jobs,
            target,
            clock,
            scheduler,
        }
    }

    #[tokio::test]
    async fn a_due_job_becomes_one_queued_run() {
        let h = harness();
        h.jobs
            .put(job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1))))
            .await
            .unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
        assert!(tick.skipped.is_empty());

        // 目标真的收到了一次触发。
        assert_eq!(h.target.fired.lock().unwrap().len(), 1);
        assert_eq!(tick.fired[0].job.as_str(), "job-1");
    }

    /// 唯一键 `job_id + scheduled_at_utc`：同一计划时间不重复创建运行。
    #[tokio::test]
    async fn the_same_scheduled_time_is_only_ever_claimed_once() {
        let h = harness();
        let slot = NOW - jiff::SignedDuration::from_mins(1);
        h.jobs.put(job("job-1", Some(slot))).await.unwrap();

        let first = h.scheduler.tick().await.unwrap();
        assert_eq!(first.fired.len(), 1);

        // 把槽位按回原处（模拟"推进没落库就崩了"），再扫一次。
        let mut stored = h
            .jobs
            .get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        stored.next_run_at = Some(slot);
        h.jobs.put(stored).await.unwrap();

        let second = h.scheduler.tick().await.unwrap();
        assert!(second.fired.is_empty(), "{second:?}");
        assert_eq!(second.skipped[0].reason, SkipReason::AlreadyFired);
    }

    /// 预检说没有新东西 → 不投出、跳过留痕，槽位照样往前推。
    #[tokio::test]
    async fn a_quiet_precheck_skips_the_slot_without_firing() {
        let h = harness();
        h.jobs
            .put(job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1))))
            .await
            .unwrap();
        h.target
            .quiet
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-1"));

        let tick = h.scheduler.tick().await.unwrap();
        assert!(tick.fired.is_empty());
        assert!(h.target.fired.lock().unwrap().is_empty());
        assert_eq!(
            tick.skipped[0].reason,
            SkipReason::Precheck("没有新东西".into())
        );
        let firings = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert_eq!(firings[0].status, komo_kernel::cron::FiringStatus::Skipped);
        assert_eq!(firings[0].error.as_deref(), Some("预检：没有新东西"));
        let stored = h
            .jobs
            .get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        assert!(stored.next_run_at.unwrap() > NOW);
    }

    /// 上一次还没结束 → 跳过本次并记录原因。
    #[tokio::test]
    async fn an_unfinished_previous_firing_skips_this_one() {
        let h = harness();
        h.jobs
            .put(job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1))))
            .await
            .unwrap();
        h.target
            .unfinished
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-1"));

        let tick = h.scheduler.tick().await.unwrap();
        assert!(tick.fired.is_empty());
        assert_eq!(tick.skipped[0].reason, SkipReason::Overlap);

        // **记录原因**（§10）：跳过留在触发记录上，不是只留在日志里。`last_error` 不
        // 行——那一列是当前状态，下一次成功触发就会把它清掉，而"昨天那一槽被跳过了"
        // 是一条历史。
        let firings = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert_eq!(firings.len(), 1, "{firings:?}");
        assert_eq!(firings[0].status, komo_kernel::cron::FiringStatus::Skipped);
        assert!(
            firings[0].error.as_deref().unwrap().contains("还没结束"),
            "{firings:?}"
        );

        // 槽位照样往前推——跳过的是这一次，不是这个 Job。
        let stored = h
            .jobs
            .get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        assert!(stored.next_run_at.unwrap() > NOW);
    }

    /// 投出去的那一条触发记录带着它的 Session / Run，状态是 `queued`——「据此可以补完
    /// 尚未写入的触发输入」（§8.5）。
    #[tokio::test]
    async fn a_fired_firing_carries_its_session_and_run() {
        let h = harness();
        let slot = NOW - jiff::SignedDuration::from_mins(1);
        h.jobs.put(job("job-1", Some(slot))).await.unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        let fired = &tick.fired[0];

        let firings = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert_eq!(firings.len(), 1);
        assert_eq!(firings[0].session.as_ref(), Some(&fired.session));
        assert_eq!(firings[0].run.as_ref(), Some(&fired.run));
        assert_eq!(firings[0].status, komo_kernel::cron::FiringStatus::Queued);
        assert_eq!(firings[0].job_version, 1, "记的是触发时那一版");

        // 「更新本次触发状态」（§10）：跑完了记 ok。
        assert!(
            h.scheduler
                .settle(
                    &CronJobId::from_raw("job-1"),
                    slot,
                    komo_kernel::cron::FiringStatus::Ok,
                    None
                )
                .await
                .unwrap()
        );
        let after = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert_eq!(after[0].status, komo_kernel::cron::FiringStatus::Ok);
        assert_eq!(after[0].run.as_ref(), Some(&fired.run), "回写状态不丢 Run");
    }

    /// Job 的 `workdir` 跟着这一次触发交给目标（§10）：`FireSpec.job` 带着完整的 Job 定义，
    /// 目标据此建会话——拿不到它，Job 的目录就无声地失效。
    #[tokio::test]
    async fn a_job_workdir_travels_with_its_firing() {
        let h = harness();
        let mut with_dir = job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1)));
        with_dir.workdir = Some(std::path::PathBuf::from("/tmp/komo-cron-ws"));
        h.jobs.put(with_dir).await.unwrap();

        h.scheduler.tick().await.unwrap();
        let fired = h.target.fired.lock().unwrap();
        assert_eq!(fired.len(), 1, "{fired:?}");
        assert_eq!(
            fired[0].job.workdir.as_deref(),
            Some(std::path::Path::new("/tmp/komo-cron-ws"))
        );
    }

    #[tokio::test]
    async fn an_allow_policy_fires_even_when_the_last_one_is_still_running() {
        let h = harness();
        let mut job = job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1)));
        job.overlap = OverlapPolicy::Allow;
        h.jobs.put(job).await.unwrap();
        h.target
            .unfinished
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-1"));

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
    }

    /// 停机期间错过的触发**不集中补跑**：推进时从此刻往后找，而**错过太久的那一槽
    /// 根本不跑**——超过这个 Job 自己的间隔就算太久（§10）。
    #[tokio::test]
    async fn a_slot_missed_by_days_is_not_made_up() {
        let h = harness();
        // 三天前的槽位，机器一直没开。这个 Job 每天一次，迟到三天就不是"迟到"了。
        let stale = NOW - jiff::SignedDuration::from_hours(24 * 3);
        h.jobs.put(job("job-1", Some(stale))).await.unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert!(tick.fired.is_empty(), "不补跑：{tick:?}");
        assert_eq!(tick.skipped[0].reason, SkipReason::TooLate);

        // **跳过留痕**：一条 `skipped` 的触发记录，说得出为什么。
        let firings = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert_eq!(firings.len(), 1, "{firings:?}");
        assert_eq!(firings[0].status, komo_kernel::cron::FiringStatus::Skipped);
        assert_eq!(firings[0].scheduled_at, stale);
        assert!(
            firings[0].error.as_deref().unwrap().contains("间隔"),
            "{firings:?}"
        );

        // 槽位照样往前推——跳过的是这一槽，不是这个 Job。
        let stored = h
            .jobs
            .get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        let next = stored.next_run_at.unwrap();
        assert!(next > NOW, "下一个槽位在未来：{next}");
        assert_eq!(
            next,
            next_occurrence(&stored.trigger, NOW, &JiffZoneResolver::new())
                .unwrap()
                .unwrap()
        );
    }

    /// 迟到但没超过自己的间隔：照跑一次，只跑一次。
    #[tokio::test]
    async fn a_slot_missed_by_less_than_the_interval_still_runs_once() {
        let h = harness();
        h.jobs
            .put(job(
                "job-1",
                Some(NOW - jiff::SignedDuration::from_hours(2)),
            ))
            .await
            .unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");

        // 再扫一次：槽位已经推到未来了，不会有第二次。
        let again = h.scheduler.tick().await.unwrap();
        assert!(again.fired.is_empty(), "{again:?}");
    }

    /// 一次性触发**永不因迟到而作废**：人指定了一个时刻要它跑一次。
    #[tokio::test]
    async fn a_one_shot_still_runs_after_a_long_outage() {
        let h = harness();
        let missed = NOW - jiff::SignedDuration::from_hours(24 * 10);
        let mut one_shot = job("job-1", Some(missed));
        one_shot.trigger = Trigger::At { at: missed };
        h.jobs.put(one_shot).await.unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
    }

    /// `@at` 是一次性：claim 之后这个 Job 就完成了，行留着当可查询的记录。
    #[tokio::test]
    async fn a_one_shot_completes_at_claim_time() {
        let h = harness();
        let mut one_shot = job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1)));
        one_shot.trigger = Trigger::At {
            at: NOW - jiff::SignedDuration::from_mins(1),
        };
        h.jobs.put(one_shot).await.unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1);

        let stored = h
            .jobs
            .get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, JobStatus::Done);
        assert_eq!(stored.next_run_at, None, "没有下一槽就不会再被找到");
    }

    /// 每分钟预检一次的条件等待（`--every 1m --precheck … --once`），槽位从 `NOW` 起。
    fn waiting_job(until: Option<Timestamp>) -> CronJob {
        let mut waiting = job("job-wait", Some(NOW));
        waiting.trigger = Trigger::Cron {
            expr: "* * * * *".into(),
            tz: TimeZone::new("UTC"),
        };
        waiting.precheck = Some("ci-finished".into());
        waiting.once = true;
        waiting.until = until;
        waiting
    }

    async fn stored(h: &Harness, id: &str) -> CronJob {
        h.jobs.get(&CronJobId::from_raw(id)).await.unwrap().unwrap()
    }

    /// 条件等待：预检没过的槽只是跳过，等待继续；第一次过了才触发，触发一次就结束。
    #[tokio::test]
    async fn a_condition_wait_keeps_checking_until_the_precheck_passes() {
        let h = harness();
        h.jobs.put(waiting_job(None)).await.unwrap();
        h.target
            .quiet
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-wait"));

        for minute in 0..2 {
            h.clock.set(NOW + jiff::SignedDuration::from_mins(minute));
            let tick = h.scheduler.tick().await.unwrap();
            assert!(tick.fired.is_empty(), "{tick:?}");
            assert_eq!(tick.skipped.len(), 1, "{tick:?}");
            let job = stored(&h, "job-wait").await;
            assert_eq!(job.status, JobStatus::Active, "预检没过不能结束等待");
            assert_eq!(
                job.next_run_at,
                Some(NOW + jiff::SignedDuration::from_mins(minute + 1))
            );
        }

        h.target.quiet.lock().unwrap().clear();
        h.clock.set(NOW + jiff::SignedDuration::from_mins(2));
        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
        assert!(!h.target.fired.lock().unwrap()[0].deadline);
        let job = stored(&h, "job-wait").await;
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(job.next_run_at, None);

        h.clock.set(NOW + jiff::SignedDuration::from_mins(3));
        let again = h.scheduler.tick().await.unwrap();
        assert!(
            again.fired.is_empty() && again.skipped.is_empty(),
            "{again:?}"
        );
    }

    /// 条件一直不满足：到截止那一槽带截止标记触发最后一次，然后结束，不在截止槽上打转。
    #[tokio::test]
    async fn a_condition_wait_fires_once_at_its_deadline_when_never_satisfied() {
        let h = harness();
        let until = NOW + jiff::SignedDuration::from_mins(2);
        h.jobs.put(waiting_job(Some(until))).await.unwrap();
        h.target
            .quiet
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-wait"));

        for minute in 0..2 {
            h.clock.set(NOW + jiff::SignedDuration::from_mins(minute));
            let tick = h.scheduler.tick().await.unwrap();
            assert!(tick.fired.is_empty(), "{tick:?}");
            assert_eq!(stored(&h, "job-wait").await.status, JobStatus::Active);
        }
        assert_eq!(stored(&h, "job-wait").await.next_run_at, Some(until));

        h.clock.set(until);
        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
        assert!(
            h.target.fired.lock().unwrap()[0].deadline,
            "截止触发要带截止标记"
        );
        let job = stored(&h, "job-wait").await;
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(job.next_run_at, None);

        h.clock.set(until + jiff::SignedDuration::from_mins(1));
        let again = h.scheduler.tick().await.unwrap();
        assert!(
            again.fired.is_empty() && again.skipped.is_empty(),
            "{again:?}"
        );
    }

    /// 一个 Job 的预检卡住（慢的外部命令），同一拍里别的到期 Job 照样判定、触发，不等它。
    /// `job-a` 排在前面（内存仓库按 id 有序）：串行判定时这里会一直卡住。
    #[tokio::test]
    async fn a_slow_precheck_does_not_hold_back_other_due_jobs() {
        let h = harness();
        let mut slow = job("job-a", Some(NOW - jiff::SignedDuration::from_mins(1)));
        slow.precheck = Some("sleep 60".into());
        h.jobs.put(slow).await.unwrap();
        h.jobs
            .put(job("job-b", Some(NOW - jiff::SignedDuration::from_mins(1))))
            .await
            .unwrap();
        h.target
            .blocked
            .lock()
            .unwrap()
            .push(CronJobId::from_raw("job-a"));

        let watch = async {
            for _ in 0..1000 {
                if !h.target.fired.lock().unwrap().is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let fired: Vec<String> = h
                .target
                .fired
                .lock()
                .unwrap()
                .iter()
                .map(|spec| spec.job.id.to_string())
                .collect();
            h.target.release.notify_one();
            fired
        };
        let (tick, fired_first) = tokio::join!(h.scheduler.tick(), watch);
        assert_eq!(fired_first, ["job-b"], "慢预检还没放行时，job-b 已经触发");
        assert_eq!(tick.unwrap().fired.len(), 2);
    }

    /// 条件等待不按「迟到超过自身间隔」跳：停了几分钟回来，照样查这一次条件。
    #[tokio::test]
    async fn a_late_condition_wait_still_checks_instead_of_skipping_as_too_late() {
        let h = harness();
        let mut late = waiting_job(None);
        late.next_run_at = Some(NOW - jiff::SignedDuration::from_mins(5));
        h.jobs.put(late).await.unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
        assert_eq!(stored(&h, "job-wait").await.status, JobStatus::Done);
    }

    /// 一个区名解析不了的 Job：跳过它，把原因写进 `last_error`，别的 Job 照跑。
    #[tokio::test]
    async fn a_job_with_a_broken_trigger_does_not_take_the_sweep_down() {
        let h = harness();
        let mut broken = job("job-broken", Some(NOW - jiff::SignedDuration::from_mins(1)));
        broken.trigger = Trigger::Cron {
            expr: "0 9 * * *".into(),
            tz: TimeZone::new("Mars/Olympus_Mons"),
        };
        h.jobs.put(broken).await.unwrap();
        h.jobs
            .put(job(
                "job-ok",
                Some(NOW - jiff::SignedDuration::from_mins(1)),
            ))
            .await
            .unwrap();

        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 2, "两个都投出去了：{tick:?}");

        let stored = h
            .jobs
            .get(&CronJobId::from_raw("job-broken"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.next_run_at, None);
        assert!(stored.last_error.is_some(), "问题要在清单里看得见");
    }

    /// **时区明确保存，到期时刻按那个区算**（§10），真 tzdb。
    ///
    /// 两个区各一条：一个没有夏令时（上海恒 +08），一个有（柏林夏令时 +02、冬令时
    /// +01）。同一个"每天 09:00"在两个区里是**三个不同的 UTC 时刻**——把区名当装饰、
    /// 拿 `Utc::now()` 直接算，这三条断言里至少两条会错。
    #[tokio::test]
    async fn a_jobs_due_instant_is_computed_in_its_own_zone() {
        let zones = JiffZoneResolver::new();

        // 上海：09:00 恒等于 UTC 01:00。
        let shanghai =
            parse_schedule("0 9 * * *", &TimeZone::new("Asia/Shanghai"), NOW, &zones).unwrap();
        let next = next_occurrence(
            &shanghai,
            "2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &zones,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            next,
            "2026-09-16T01:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );

        // 柏林：夏令时里 09:00 = UTC 07:00。
        let berlin =
            parse_schedule("0 9 * * *", &TimeZone::new("Europe/Berlin"), NOW, &zones).unwrap();
        let summer = next_occurrence(
            &berlin,
            "2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &zones,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            summer,
            "2026-09-16T07:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );

        // 同一个 Job，冬令时里 09:00 = UTC 08:00。**同一个表达式、同一个区、不同的
        // UTC 时刻**——这正是"时区只存名字、到期现算"要的。
        let winter = next_occurrence(
            &berlin,
            "2026-11-15T12:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &zones,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            winter,
            "2026-11-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
    }

    /// 到期判定走的也是那个区：一个上海的 09:00 Job 在 UTC 01:00 到期，不是 09:00。
    #[tokio::test]
    async fn a_shanghai_job_fires_at_its_own_nine_oclock() {
        let h = harness();
        let mut shanghai = job("job-1", None);
        shanghai
            .advance(NOW, &JiffZoneResolver::new())
            .expect("算得出槽位");
        let slot = shanghai.next_run_at.unwrap();
        assert_eq!(
            slot,
            "2026-09-16T01:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            "上海的 9 点是 UTC 的 1 点"
        );
        h.jobs.put(shanghai).await.unwrap();

        // UTC 09:00 的前一刻还没到期。
        h.clock
            .set("2026-09-16T00:59:00Z".parse::<jiff::Timestamp>().unwrap());
        assert!(h.scheduler.tick().await.unwrap().fired.is_empty());

        h.clock
            .set("2026-09-16T01:00:30Z".parse::<jiff::Timestamp>().unwrap());
        assert_eq!(h.scheduler.tick().await.unwrap().fired.len(), 1);
    }

    /// §10：手动 run 用独立的幂等键，不冒充定时触发。
    #[tokio::test]
    async fn a_manual_run_does_not_pretend_to_be_a_scheduled_firing() {
        let h = harness();
        let slot = NOW + jiff::SignedDuration::from_hours(1);
        h.jobs.put(job("job-1", Some(slot))).await.unwrap();

        let fired = h
            .scheduler
            .run_now(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap();
        assert!(!fired.deduplicated);

        // 没占用那个计划时间：到点了照样触发。
        let firings = h
            .jobs
            .firings(&CronJobId::from_raw("job-1"), 10)
            .await
            .unwrap();
        assert!(firings.is_empty(), "手动 run 不写触发记录：{firings:?}");

        h.clock.set(slot + jiff::SignedDuration::from_mins(1));
        let tick = h.scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1);
    }

    #[tokio::test]
    async fn a_job_that_is_not_due_yet_is_left_alone() {
        let h = harness();
        h.jobs
            .put(job(
                "job-1",
                Some(NOW + jiff::SignedDuration::from_hours(1)),
            ))
            .await
            .unwrap();
        assert_eq!(h.scheduler.tick().await.unwrap(), CronTick::default());
    }

    /// Job 的模型覆盖按**完整模型配置**解析，不去拼一个模型名和另一个的端点。
    #[tokio::test]
    async fn a_job_model_override_is_a_whole_config() {
        let h = harness();
        let mut with_override = job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1)));
        with_override.model = Some(ModelConfig {
            provider: "openai_responses".into(),
            base_url: "https://other.example.com/v1".into(),
            model: "job-model".into(),
            api_key_env: "OTHER_KEY".into(),
            auth: None,
            effort: None,
            efforts: None,
            timeout_secs: 60,
            context_window: None,
            price: None,
        });
        with_override.effort = Some(komo_kernel::types::model::Effort::new("high"));
        h.jobs.put(with_override).await.unwrap();

        h.scheduler.tick().await.unwrap();

        // 交给目标的是 Job 自己的那份配置，不是主模型的。
        let fired = h.target.fired.lock().unwrap();
        assert_eq!(fired[0].model.model, "job-model");
    }

    /// 触发期间改定时的目标：模拟命令型 Job 正在跑命令时，操作者在网页上暂停或改了时间。
    struct EditingTarget {
        jobs: Arc<MemCronRepo>,
        reschedule_to: Option<Timestamp>,
    }

    #[async_trait]
    impl CronTarget for EditingTarget {
        async fn fire(&self, spec: FireSpec) -> Result<FiredRef, CronError> {
            let mut job = self.jobs.get(&spec.job.id).await.unwrap().unwrap();
            match self.reschedule_to {
                // 改时间是改定义：走 `put`，版本 +1。
                Some(at) => {
                    job.next_run_at = Some(at);
                    self.jobs.put(job).await.unwrap();
                }
                // 暂停只走 `advance`，版本不动（`http/schedule.rs` 的 `store_job`）。
                None => self
                    .jobs
                    .advance(&job.id, job.next_run_at, JobStatus::Paused, None)
                    .await
                    .unwrap(),
            }
            Ok(FiredRef {
                run: RunId::from_raw("run-1"),
                deduplicated: false,
            })
        }

        async fn has_unfinished(
            &self,
            _jobs: &dyn CronRepo,
            _job: &CronJobId,
        ) -> Result<bool, CronError> {
            Ok(false)
        }
    }

    async fn fire_while_editing(reschedule_to: Option<Timestamp>) -> CronJob {
        let jobs = Arc::new(MemCronRepo::new());
        jobs.put(job("job-1", Some(NOW - jiff::SignedDuration::from_mins(1))))
            .await
            .unwrap();
        let scheduler = CronScheduler::new(
            Arc::clone(&jobs) as Arc<dyn CronRepo>,
            Arc::new(EditingTarget {
                jobs: Arc::clone(&jobs),
                reschedule_to,
            }) as Arc<dyn CronTarget>,
            Arc::new(TestClock::at(NOW)),
            Arc::new(JiffZoneResolver::new()),
            model(),
        );
        let tick = scheduler.tick().await.unwrap();
        assert_eq!(tick.fired.len(), 1, "{tick:?}");
        jobs.get(&CronJobId::from_raw("job-1"))
            .await
            .unwrap()
            .unwrap()
    }

    /// 触发期间暂停：接口已经答了成功，触发结束不能把它改回 `Active`。
    #[tokio::test]
    async fn pausing_while_a_firing_runs_stays_paused() {
        let stored = fire_while_editing(None).await;
        assert_eq!(stored.status, JobStatus::Paused);
    }

    /// 触发期间改了时间：留着新的下一个槽位，不被触发前的快照推进覆盖。
    #[tokio::test]
    async fn rescheduling_while_a_firing_runs_keeps_the_new_slot() {
        let new_slot = NOW + jiff::SignedDuration::from_hours(5);
        let stored = fire_while_editing(Some(new_slot)).await;
        assert_eq!(stored.next_run_at, Some(new_slot));
        assert_eq!(stored.status, JobStatus::Active);
    }
}

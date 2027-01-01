//! `CronRepo` 的 `automations` 表实现：调度器与 Gateway 现在从这里取重复的 automation
//! （`docs/lean.md` §2.2、§6.1；表见 [`crate::models::automation`]）。
//!
//! 与原来挂在 `matters` 行上的旧实现（已删）的区别：
//!
//! - **一行一个 automation，`item_id` 可选**。有关联的事项就跟着它走：只有事项还在追踪（进行中 /
//!   等待中）才触发，事项不存在也不触发；没有关联的永远追踪。一个事项可以有不止一个 automation。
//! - **`put` 不再要求事项存在**，只在给了 `item` 时核对它存在（报错同旧的"目标 X 不存在"）。
//! - **名字自己存**（`name`），不再取事项标题。
//! - 提示词 / 命令都没写、又关联着事项时，到点做的事仍取事项的说明（活的：说明改了下一次就跟着改）。
//!
//! 触发记录在 `cron_firings`（唯一键 `job_id + scheduled_at`，同一计划时间不重复创建运行）。
//!
//! # 迁移
//!
//! [`migrate_schedules_into_automations`] 在 Gateway 启动时跑一次：把 `matters` 行上还留着的定时搬成
//! 这张表的行（`id` 与 `item_id` 都沿用事项 id，所以 `cron_firings` 的历史不用改键），再清掉 `matters`
//! 上那几列——所以它可重入，第二遍什么都不做，被去掉的 automation 也不会因为旧列复活。领域（area）
//! 并进 automation：有定时的转成 automation（标准写进提示词），没有定时的留在原处。

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::cron::{
    CronFiring, CronJob, FiringStatus, JobStatus, NotifyPolicy, OverlapPolicy, ScheduleSeen,
    Trigger,
};
use komo_kernel::durable::ConversationId;
use komo_kernel::traits::{CronCreateOutcome, CronRepo, RepoError, StoreError};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{CronJobId, ItemId, RunId, SessionId};
use komo_kernel::types::item::ItemStatus;
use komo_kernel::types::model::{Effort, ModelConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::db::{
    BoxFuture, Db, decode, encode, from_ts, from_ts_opt, map_toasty, to_ts, to_ts_opt,
};
use crate::models::{AutomationRow, CronFiringRow, ItemRow};

/// Turso 上的 [`CronRepo`]，读写 `automations` 表。
#[derive(Debug, Clone)]
pub struct TursoAutomationRepo {
    db: Db,
}

impl TursoAutomationRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

/// `matters.schedule` 里存的定时定义（只有启动时的迁移读它）：[`CronJob`] 去掉 id / 名字与运行状态。
/// `automations.def` 存的也是这个形状。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleDef {
    /// 定义版本：每次 `put` +1（§10）。
    pub version: u64,
    pub trigger: Trigger,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default)]
    pub overlap: OverlapPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    #[serde(default)]
    pub notify: NotifyPolicy,
    /// 以下三个是 `docs/slim.md` §4 加的，缺省就是旧行为，不写迁移。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<ConversationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

impl ScheduleDef {
    pub(crate) fn of(job: &CronJob) -> ScheduleDef {
        ScheduleDef {
            version: job.version.max(1),
            trigger: job.trigger.clone(),
            prompt: job.prompt.clone(),
            command: job.command.clone(),
            precheck: job.precheck.clone(),
            workdir: job.workdir.as_ref().map(|p| p.display().to_string()),
            overlap: job.overlap,
            model: job.model.clone(),
            effort: job.effort.clone(),
            skills: job.skills.clone(),
            max_rounds: job.max_rounds,
            notify: job.notify,
            once: job.once,
            until: job.until,
            wake: job.wake,
            bot: job.bot.clone(),
        }
    }
}

/// 唯一键 `job_id + scheduled_at` 的确定性行 ID。
pub fn firing_id(job: &CronJobId, scheduled_at: Timestamp) -> String {
    ContentHash::of_str(&format!("{job}@{}", to_ts(scheduled_at)))
        .as_str()
        .to_string()
}

/// Item 此刻还没结案：planned / in_progress / waiting / needs_you 照常响，done / canceled 不再响
/// （`docs/slim.md` §4）。读不出的状态不响。
pub(crate) fn tracked(state: &str) -> bool {
    state
        .parse::<ItemStatus>()
        .is_ok_and(|status| !status.is_closed())
}

pub(crate) fn not_a_goal(id: &str) -> StoreError {
    StoreError::NotFound {
        what: format!("目标 {id}"),
    }
}

fn job_from_row(row: &AutomationRow, item: Option<&ItemRow>) -> Result<CronJob, StoreError> {
    let def: ScheduleDef = decode(&row.def, "automations.def")?;
    Ok(CronJob {
        id: CronJobId::from_raw(row.id.clone()),
        name: row.name.clone(),
        version: def.version,
        trigger: def.trigger,
        // 没写提示词也没写命令：关联着事项就取事项的说明（活的）。
        prompt: if def.prompt.is_empty() && def.command.is_none() {
            item.and_then(|item| item.description.clone())
                .unwrap_or_default()
        } else {
            def.prompt
        },
        command: def.command,
        precheck: def.precheck,
        workdir: def.workdir.map(std::path::PathBuf::from),
        // 一个读不出来的启停读成 `paused`：宁可不响，也不要在不该响的时候响。
        status: JobStatus::parse(&row.status).unwrap_or(JobStatus::Paused),
        overlap: def.overlap,
        model: def.model,
        effort: def.effort,
        skills: def.skills,
        notify: def.notify,
        max_rounds: def.max_rounds,
        next_run_at: from_ts_opt(row.next_run_at),
        last_error: row.last_error.clone(),
        item: row.item_id.clone().map(ItemId::from_raw),
        once: def.once,
        until: def.until,
        wake: def.wake,
        bot: def.bot,
    })
}

/// 这些 automation 关联的事项（一次读出来）。
async fn items_of(
    ex: &mut dyn toasty::Executor,
    rows: &[AutomationRow],
) -> Result<BTreeMap<String, ItemRow>, StoreError> {
    if rows.iter().all(|row| row.item_id.is_none()) {
        return Ok(BTreeMap::new());
    }
    Ok(ItemRow::all()
        .exec(ex)
        .await
        .map_err(map_toasty)?
        .into_iter()
        .map(|item| (item.id.clone(), item))
        .collect())
}

#[async_trait]
impl CronRepo for TursoAutomationRepo {
    async fn list(&self) -> Result<Vec<CronJob>, RepoError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    let mut rows = AutomationRow::all().exec(&mut *ex).await.map_err(map_toasty)?;
                    rows.sort_by(|a, b| a.id.cmp(&b.id));
                    let items = items_of(ex, &rows).await?;
                    let mut out = Vec::with_capacity(rows.len());
                    for row in &rows {
                        let item = row.item_id.as_ref().and_then(|id| items.get(id));
                        // 一个**存储**的定义若读不出来，跳过并 warn，不要让一行数据把整张清单带走（§10）。
                        match job_from_row(row, item) {
                            Ok(job) => out.push(job),
                            Err(error) => {
                                tracing::warn!(automation = %row.id, %error, "跳过一个读不出来的 automation")
                            }
                        }
                    }
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<CronJob>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn get(&self, id: &CronJobId) -> Result<Option<CronJob>, RepoError> {
        let id = id.to_string();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let Some(row) = AutomationRow::filter_by_id(&id)
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Ok(None);
                    };
                    let item = match &row.item_id {
                        Some(item) => ItemRow::filter_by_id(item.as_str())
                            .first()
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?,
                        None => None,
                    };
                    job_from_row(&row, item.as_ref()).map(Some)
                }) as BoxFuture<'_, Result<Option<CronJob>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn put(&self, job: CronJob) -> Result<CronJob, RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let job = job.clone();
                Box::pin(async move {
                    let existing = AutomationRow::filter_by_id(job.id.as_str())
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let item = match &job.item {
                        Some(item) => {
                            let Some(row) = ItemRow::filter_by_id(item.as_str())
                                .first()
                                .exec(&mut *ex)
                                .await
                                .map_err(map_toasty)?
                            else {
                                return Err(not_a_goal(item.as_str()));
                            };
                            Some(row)
                        }
                        None => None,
                    };
                    let mut job = job;
                    // **定时版本递增**——定义改了就是新的一版（§10）。新建的从 1 起。
                    job.version = match existing
                        .as_ref()
                        .and_then(|row| decode::<ScheduleDef>(&row.def, "automations.def").ok())
                    {
                        Some(existing) => existing.version + 1,
                        None => job.version.max(1),
                    };
                    let mut def = ScheduleDef::of(&job);
                    // 读出来的 `prompt` 可能是现取的事项说明：原样写回去会把它冻成快照，说明之后再改就
                    // 不跟了。没有命令、提示词又正好等于当前说明的，仍存成「没写」。
                    if job.command.is_none()
                        && item
                            .as_ref()
                            .is_some_and(|m| m.description.as_deref() == Some(job.prompt.as_str()))
                    {
                        def.prompt = String::new();
                    }
                    let now = to_ts(Timestamp::now());
                    let item_id = job.item.as_ref().map(ToString::to_string);
                    match existing {
                        Some(mut row) => {
                            row.update()
                                .name(job.name.clone())
                                .item_id(item_id)
                                .def(encode(&def)?)
                                .status(job.status.as_str())
                                .next_run_at(to_ts_opt(job.next_run_at))
                                .last_error(job.last_error.clone())
                                .updated_at(now)
                                .exec(ex)
                                .await
                                .map_err(map_toasty)?;
                        }
                        None => {
                            toasty::create!(AutomationRow {
                                id: job.id.as_str(),
                                name: job.name.clone(),
                                item_id,
                                def: encode(&def)?,
                                status: job.status.as_str(),
                                next_run_at: to_ts_opt(job.next_run_at),
                                last_error: job.last_error.clone(),
                                created_at: now,
                                updated_at: now,
                                request_key: None::<String>,
                                request_hash: None::<String>,
                            })
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                        }
                    }
                    Ok(job)
                }) as BoxFuture<'_, Result<CronJob, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn lookup_request_key(
        &self,
        request_key: &str,
        request_hash: &str,
    ) -> Result<Option<CronCreateOutcome>, RepoError> {
        let request_key = request_key.to_owned();
        let request_hash = request_hash.to_owned();
        self.db
            .read(move |ex| {
                let (request_key, request_hash) = (request_key.clone(), request_hash.clone());
                Box::pin(async move {
                    let Some(row) = AutomationRow::filter(
                        AutomationRow::fields()
                            .request_key()
                            .eq(Some(request_key.clone())),
                    )
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                    else {
                        return Ok(None);
                    };
                    if row.request_hash.as_deref() != Some(request_hash.as_str()) {
                        return Ok(Some(CronCreateOutcome::Conflict));
                    }
                    let item = match &row.item_id {
                        Some(item) => ItemRow::filter_by_id(item.as_str())
                            .first()
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?,
                        None => None,
                    };
                    Ok(Some(CronCreateOutcome::Deduplicated(job_from_row(
                        &row,
                        item.as_ref(),
                    )?)))
                }) as BoxFuture<'_, Result<Option<CronCreateOutcome>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn create_idempotent(
        &self,
        job: CronJob,
        request_key: &str,
        request_hash: &str,
    ) -> Result<CronCreateOutcome, RepoError> {
        let request_key = request_key.to_owned();
        let request_hash = request_hash.to_owned();
        self.db
            .with_write_retry(move |ex| {
                let (job, request_key, request_hash) =
                    (job.clone(), request_key.clone(), request_hash.clone());
                Box::pin(async move {
                    if let Some(existing) = AutomationRow::filter(
                        AutomationRow::fields()
                            .request_key()
                            .eq(Some(request_key.clone())),
                    )
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                    {
                        if existing.request_hash.as_deref() != Some(request_hash.as_str()) {
                            return Ok(CronCreateOutcome::Conflict);
                        }
                        let item = match &existing.item_id {
                            Some(item) => ItemRow::filter_by_id(item.as_str())
                                .first()
                                .exec(ex)
                                .await
                                .map_err(map_toasty)?,
                            None => None,
                        };
                        return Ok(CronCreateOutcome::Deduplicated(job_from_row(
                            &existing,
                            item.as_ref(),
                        )?));
                    }
                    let item = match &job.item {
                        Some(item) => {
                            let Some(row) = ItemRow::filter_by_id(item.as_str())
                                .first()
                                .exec(&mut *ex)
                                .await
                                .map_err(map_toasty)?
                            else {
                                return Err(not_a_goal(item.as_str()));
                            };
                            Some(row)
                        }
                        None => None,
                    };
                    let mut job = job;
                    job.version = job.version.max(1);
                    let mut def = ScheduleDef::of(&job);
                    if job.command.is_none()
                        && item
                            .as_ref()
                            .is_some_and(|m| m.description.as_deref() == Some(job.prompt.as_str()))
                    {
                        def.prompt = String::new();
                    }
                    let now = to_ts(Timestamp::now());
                    let item_id = job.item.as_ref().map(ToString::to_string);
                    toasty::create!(AutomationRow {
                        id: job.id.as_str(),
                        name: job.name.clone(),
                        item_id,
                        def: encode(&def)?,
                        status: job.status.as_str(),
                        next_run_at: to_ts_opt(job.next_run_at),
                        last_error: job.last_error.clone(),
                        created_at: now,
                        updated_at: now,
                        request_key: Some(request_key),
                        request_hash: Some(request_hash),
                    })
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(CronCreateOutcome::Created(job))
                }) as BoxFuture<'_, Result<CronCreateOutcome, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn advance(
        &self,
        id: &CronJobId,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<(), RepoError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let (id, last_error) = (id.clone(), last_error.clone());
                Box::pin(async move {
                    let Some(mut row) = AutomationRow::filter_by_id(&id)
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        // 推进一个不存在的定时是错误，不是无声无息。
                        return Err(StoreError::NotFound {
                            what: format!("automation {id}"),
                        });
                    };
                    // **只写这三列**：定义版本一个字都不动——推进槽位不是定义变更（§10）。
                    row.update()
                        .next_run_at(to_ts_opt(next_run_at))
                        .status(status.as_str())
                        .last_error(last_error)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn advance_from(
        &self,
        id: &CronJobId,
        seen: ScheduleSeen,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<bool, RepoError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let (id, last_error) = (id.clone(), last_error.clone());
                Box::pin(async move {
                    let Some(mut row) = AutomationRow::filter_by_id(&id)
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Err(StoreError::NotFound {
                            what: format!("automation {id}"),
                        });
                    };
                    // 核对与写在同一个事务里：触发期间被暂停 / 改时间 / 改定义的，留着别人的写入。
                    if job_from_row(&row, None)?.seen() != seen {
                        return Ok(false);
                    }
                    row.update()
                        .next_run_at(to_ts_opt(next_run_at))
                        .status(status.as_str())
                        .last_error(last_error)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    Ok(true)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn remove(&self, id: &CronJobId) -> Result<bool, RepoError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    // 触发历史（`cron_firings`）与关联的事项都留着。
                    let Some(row) = AutomationRow::filter_by_id(&id)
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Ok(false);
                    };
                    row.delete().exec(ex).await.map_err(map_toasty)?;
                    Ok(true)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn for_item(&self, item: &ItemId) -> Result<Vec<CronJob>, RepoError> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .filter(|job| job.item.as_ref() == Some(item))
            .collect())
    }

    async fn due(&self, now: Timestamp) -> Result<Vec<CronJob>, RepoError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    // 走 `automations_next_run` 索引：只取槽位已到的行，再按启停与事项状态筛。
                    let mut rows = AutomationRow::filter(
                        AutomationRow::fields()
                            .next_run_at()
                            .gt(0)
                            .and(AutomationRow::fields().next_run_at().le(to_ts(now))),
                    )
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    rows.sort_by(|a, b| a.id.cmp(&b.id));
                    let items = items_of(ex, &rows).await?;
                    let mut out = Vec::new();
                    for row in &rows {
                        let item = row.item_id.as_ref().map(|id| items.get(id));
                        // 关联着事项：事项要还在追踪；事项不在了也不响。
                        if let Some(item) = item
                            && !item.is_some_and(|item| tracked(&item.state))
                        {
                            continue;
                        }
                        match job_from_row(row, item.flatten()) {
                            Ok(job) if job.is_due(now) => out.push(job),
                            Ok(_) => {}
                            Err(error) => {
                                tracing::warn!(automation = %row.id, %error, "跳过一个读不出来的 automation")
                            }
                        }
                    }
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<CronJob>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn claim_firing(&self, firing: CronFiring) -> Result<bool, RepoError> {
        let now = Timestamp::now();
        self.db
            .with_write_retry(move |ex| {
                let firing = firing.clone();
                Box::pin(async move {
                    let id = firing_id(&firing.job, firing.scheduled_at);
                    if CronFiringRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                        .is_some()
                    {
                        return Ok(false);
                    }
                    toasty::create!(CronFiringRow {
                        id,
                        job_id: firing.job.as_str(),
                        job_version: i64::try_from(firing.job_version).unwrap_or(i64::MAX),
                        scheduled_at: to_ts(firing.scheduled_at),
                        prompt: firing.prompt.clone(),
                        session_id: firing.session.as_ref().map(|s| s.to_string()),
                        run_id: firing.run.as_ref().map(|r| r.to_string()),
                        status: firing.status.as_str(),
                        error: firing.error.clone(),
                        created_at: to_ts(now),
                    })
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(true)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn update_firing(&self, firing: CronFiring) -> Result<bool, RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let firing = firing.clone();
                Box::pin(async move {
                    let id = firing_id(&firing.job, firing.scheduled_at);
                    let Some(mut row) = CronFiringRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        // 手动 run 没有触发记录：说"没有这一行"，不是报错。
                        return Ok(false);
                    };
                    row.update()
                        .session_id(firing.session.as_ref().map(|s| s.to_string()))
                        .run_id(firing.run.as_ref().map(|r| r.to_string()))
                        .status(firing.status.as_str())
                        .error(firing.error.clone())
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    Ok(true)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn firings(&self, id: &CronJobId, limit: u32) -> Result<Vec<CronFiring>, RepoError> {
        let id = id.to_string();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let mut rows =
                        CronFiringRow::filter(CronFiringRow::fields().job_id().eq(id.as_str()))
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                    // 新的在前：问"上一次怎么样"的人要的是最近那次。
                    rows.sort_by_key(|row| std::cmp::Reverse(row.scheduled_at));
                    rows.truncate(limit as usize);
                    Ok(rows
                        .into_iter()
                        .map(|row| CronFiring {
                            job: CronJobId::from_raw(row.job_id),
                            job_version: row.job_version.max(0) as u64,
                            scheduled_at: from_ts(row.scheduled_at),
                            prompt: row.prompt,
                            session: row.session_id.map(SessionId::from_raw),
                            run: row.run_id.map(RunId::from_raw),
                            status: firing_status(&row.status),
                            error: row.error,
                        })
                        .collect::<Vec<_>>())
                }) as BoxFuture<'_, Result<Vec<CronFiring>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

/// 一个读不出来的触发状态读成 `queued`——**不要让一行数据把整张历史带走**（§10 那条
/// 「跳过一个读不出来的 cron job」是同一条理由）。
fn firing_status(raw: &str) -> FiringStatus {
    match raw {
        "ok" => FiringStatus::Ok,
        "error" => FiringStatus::Error,
        "waiting" => FiringStatus::Waiting,
        "skipped" => FiringStatus::Skipped,
        _ => FiringStatus::Queued,
    }
}

/// 启动时的迁移（可重入）：`matters` 行上留着的定时 → `automations` 的行，再清掉那几列。见模块文档。
/// 返回搬了几个。
pub async fn migrate_schedules_into_automations(db: &Db) -> Result<usize, StoreError> {
    db.with_write_retry(|ex| {
        Box::pin(async move {
            let mut items = ItemRow::all().exec(&mut *ex).await.map_err(map_toasty)?;
            items.sort_by(|a, b| a.id.cmp(&b.id));
            let now = to_ts(Timestamp::now());
            let mut moved = 0usize;
            for mut item in items {
                let Some(raw) = item.schedule.clone() else {
                    continue;
                };
                let already = AutomationRow::filter_by_id(item.id.as_str())
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                    .is_some();
                if !already {
                    let mut def: ScheduleDef = decode(&raw, "matters.schedule")?;
                    // 领域并进 automation：标准写进提示词（没写提示词也没写命令时，说明与标准就是到点
                    // 要做的事）。
                    if item.kind == "area" && def.prompt.is_empty() && def.command.is_none() {
                        def.prompt = [item.description.as_deref(), item.standard.as_deref()]
                            .into_iter()
                            .flatten()
                            .filter(|text| !text.trim().is_empty())
                            .collect::<Vec<_>>()
                            .join("\n\n");
                    }
                    toasty::create!(AutomationRow {
                        id: item.id.as_str(),
                        name: item.title.clone(),
                        item_id: Some(item.id.clone()),
                        def: encode(&def)?,
                        status: item.schedule_status.clone(),
                        next_run_at: item.next_run_at,
                        last_error: item.last_error.clone(),
                        created_at: now,
                        updated_at: now,
                        request_key: None::<String>,
                        request_hash: None::<String>,
                    })
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    moved += 1;
                }
                // 只清定时那几列，事项本身（`revision` / `updated_at`）一个字都不动。
                item.update()
                    .schedule(None::<String>)
                    .schedule_status(JobStatus::Active.as_str())
                    .next_run_at(0)
                    .last_error(None::<String>)
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
            }
            Ok(moved)
        }) as BoxFuture<'_, Result<usize, StoreError>>
    })
    .await
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuxBotRewriteCounts {
    pub automations: usize,
    pub cron_firings: usize,
    pub suggestions: usize,
}

/// 启动迁移：把 `automations`（`look-around:<old_id>`）、`cron_firings` 与 `suggestions`
/// 里引用旧 agent id 的行改成新的 bot UUID（可重复跑）。
pub async fn rewrite_bot_ids_in_aux_db(
    db: &Db,
    mapping: &BTreeMap<String, String>,
) -> Result<AuxBotRewriteCounts, StoreError> {
    if mapping.is_empty() {
        return Ok(AuxBotRewriteCounts::default());
    }
    let mapping = mapping.clone();
    db.with_write_retry(move |ex| {
        let mapping = mapping.clone();
        Box::pin(async move {
            let mut counts = AuxBotRewriteCounts::default();

            for (old_id, new_id) in &mapping {
                if old_id == new_id {
                    continue;
                }
                let old_job = format!("look-around:{old_id}");
                let new_job = format!("look-around:{new_id}");
                if let Some(old_row) = AutomationRow::filter_by_id(&old_job)
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                {
                    let already = AutomationRow::filter_by_id(&new_job)
                        .first()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                        .is_some();
                    if !already {
                        toasty::create!(AutomationRow {
                            id: new_job.as_str(),
                            name: old_row.name.clone(),
                            item_id: old_row.item_id.clone(),
                            def: old_row.def.clone(),
                            status: old_row.status.clone(),
                            next_run_at: old_row.next_run_at,
                            last_error: old_row.last_error.clone(),
                            created_at: old_row.created_at,
                            updated_at: old_row.updated_at,
                            request_key: old_row.request_key.clone(),
                            request_hash: old_row.request_hash.clone(),
                        })
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    }
                    old_row.delete().exec(&mut *ex).await.map_err(map_toasty)?;
                    counts.automations += 1;
                }
            }

            let firings = CronFiringRow::all()
                .exec(&mut *ex)
                .await
                .map_err(map_toasty)?;
            for mut firing in firings {
                let Some(old_agent) = firing.job_id.strip_prefix("look-around:") else {
                    continue;
                };
                if let Some(new_agent) = mapping.get(old_agent)
                    && old_agent != new_agent
                {
                    let new_job = format!("look-around:{new_agent}");
                    firing
                        .update()
                        .job_id(new_job.as_str())
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    counts.cron_firings += 1;
                }
            }

            let suggestions = crate::models::SuggestionRow::all()
                .exec(&mut *ex)
                .await
                .map_err(map_toasty)?;
            for mut suggestion in suggestions {
                if let Some(new_agent) = mapping.get(&suggestion.agent)
                    && &suggestion.agent != new_agent
                {
                    suggestion
                        .update()
                        .agent(new_agent.as_str())
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    counts.suggestions += 1;
                }
            }

            Ok(counts)
        }) as BoxFuture<'_, Result<AuxBotRewriteCounts, StoreError>>
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repos::item::TursoItemRepo;
    use komo_kernel::cron::{OverlapPolicy, TimeZone, Trigger};
    use komo_kernel::traits::ItemRepo;
    use komo_kernel::types::item::{ItemChange, ItemStatus, NewItem, transition};

    const NOW: Timestamp = jiff::Timestamp::constant(1789459200, 0) /* 2026-09-15T08:00:00Z */;

    mod props;

    async fn temp() -> (Db, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("aux.db"))
            .await
            .expect("打开库");
        (db, dir)
    }

    async fn item(db: &Db, id: &str) {
        let item = NewItem {
            title: "晨间摘要".into(),
            done_means: None,
            description: None,
            status: ItemStatus::InProgress,
            assignee: None,
        }
        .build(ItemId::from_raw(id), NOW)
        .unwrap();
        TursoItemRepo::new(db.clone())
            .put(item, None)
            .await
            .unwrap();
    }

    fn job(id: &str, item: Option<&str>) -> CronJob {
        CronJob {
            id: CronJobId::from_raw(id),
            name: "每天看一眼".into(),
            version: 1,
            trigger: Trigger::Cron {
                expr: "0 9 * * *".into(),
                tz: TimeZone::new("Asia/Shanghai"),
            },
            prompt: "整理今天的动态".into(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec!["memos".into()],
            max_rounds: Some(12),
            notify: Default::default(),
            next_run_at: Some(NOW - jiff::SignedDuration::from_mins(1)),
            last_error: None,
            item: item.map(ItemId::from_raw),
            once: false,
            until: None,
            wake: None,
            bot: None,
        }
    }

    /// 不属于任何事项的 automation：读写往返，名字是自己的。
    #[tokio::test]
    async fn a_standalone_automation_round_trips_without_any_item() {
        let (db, _dir) = temp().await;
        let repo = TursoAutomationRepo::new(db);
        let stored = repo.put(job("auto-1", None)).await.unwrap();
        let read = repo
            .get(&CronJobId::from_raw("auto-1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read, stored);
        assert_eq!(read.name, "每天看一眼");
        assert_eq!(read.item, None);
        assert_eq!(repo.list().await.unwrap().len(), 1);
        assert_eq!(
            repo.due(NOW).await.unwrap().len(),
            1,
            "没有关联事项就一直追踪"
        );
    }

    /// 关联事项时事项要存在；一个事项可以有不止一个 automation；`for_item` 找得到它们。
    #[tokio::test]
    async fn an_item_link_must_exist_and_one_item_can_have_several_automations() {
        let (db, _dir) = temp().await;
        item(&db, "g-1").await;
        let repo = TursoAutomationRepo::new(db);
        assert!(matches!(
            repo.put(job("auto-x", Some("nope"))).await,
            Err(RepoError::NotFound { .. })
        ));
        repo.put(job("auto-1", Some("g-1"))).await.unwrap();
        repo.put(job("auto-2", Some("g-1"))).await.unwrap();
        repo.put(job("auto-3", None)).await.unwrap();
        let found = repo.for_item(&ItemId::from_raw("g-1")).await.unwrap();
        let ids: Vec<&str> = found.iter().map(|job| job.id.as_str()).collect();
        assert_eq!(ids, ["auto-1", "auto-2"]);
    }

    /// 定义版本每次 `put` +1；推进槽位不动版本。
    #[tokio::test]
    async fn put_bumps_the_version_and_advance_does_not() {
        let (db, _dir) = temp().await;
        let repo = TursoAutomationRepo::new(db);
        assert_eq!(repo.put(job("a", None)).await.unwrap().version, 1);
        assert_eq!(repo.put(job("a", None)).await.unwrap().version, 2);
        let id = CronJobId::from_raw("a");
        repo.advance(
            &id,
            Some(NOW + jiff::SignedDuration::from_hours(24)),
            JobStatus::Active,
            None,
        )
        .await
        .unwrap();
        let read = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(read.version, 2);
        assert_eq!(
            read.next_run_at,
            Some(NOW + jiff::SignedDuration::from_hours(24))
        );
        // 触发期间被别人改过：`advance_from` 看到的状态对不上，不写。
        let seen = ScheduleSeen {
            version: 1,
            status: JobStatus::Active,
            next_run_at: None,
        };
        assert!(
            !repo
                .advance_from(&id, seen, None, JobStatus::Done, None)
                .await
                .unwrap()
        );
    }

    /// 到点的筛选：暂停的、槽位没到的、关联的事项不再追踪的都不响；没有关联的照响。
    #[tokio::test]
    async fn due_skips_paused_future_and_untracked_item_automations() {
        let (db, _dir) = temp().await;
        for id in ["g-1", "g-4"] {
            item(&db, id).await;
        }
        let repo = TursoAutomationRepo::new(db.clone());
        repo.put(job("a-1", Some("g-1"))).await.unwrap();
        let mut paused = job("a-2", None);
        paused.status = JobStatus::Paused;
        repo.put(paused).await.unwrap();
        let mut later = job("a-3", None);
        later.next_run_at = Some(NOW + jiff::SignedDuration::from_hours(1));
        repo.put(later).await.unwrap();
        repo.put(job("a-4", Some("g-4"))).await.unwrap();
        repo.put(job("a-5", None)).await.unwrap();

        // g-4 取消了：它名下的 automation 不响。
        let items = TursoItemRepo::new(db);
        let read = items.get(&ItemId::from_raw("g-4")).await.unwrap().unwrap();
        let retired = transition(&read, &ItemChange::Cancel, NOW)
            .unwrap()
            .unwrap();
        items.put(retired, Some(1)).await.unwrap();

        let due: Vec<String> = repo
            .due(NOW)
            .await
            .unwrap()
            .into_iter()
            .map(|job| job.id.to_string())
            .collect();
        assert_eq!(due, ["a-1", "a-5"]);
    }

    /// 去掉：行没了，触发历史与关联的事项都在；再去掉答 `false`。
    #[tokio::test]
    async fn removing_keeps_the_item_and_the_firings() {
        let (db, _dir) = temp().await;
        item(&db, "g-1").await;
        let repo = TursoAutomationRepo::new(db.clone());
        repo.put(job("a-1", Some("g-1"))).await.unwrap();
        let id = CronJobId::from_raw("a-1");
        repo.claim_firing(CronFiring {
            job: id.clone(),
            job_version: 1,
            scheduled_at: NOW,
            prompt: "x".into(),
            session: None,
            run: None,
            status: Default::default(),
            error: None,
        })
        .await
        .unwrap();
        assert!(repo.remove(&id).await.unwrap());
        assert!(!repo.remove(&id).await.unwrap());
        assert!(repo.get(&id).await.unwrap().is_none());
        assert_eq!(repo.firings(&id, 10).await.unwrap().len(), 1);
        assert!(
            TursoItemRepo::new(db)
                .get(&ItemId::from_raw("g-1"))
                .await
                .unwrap()
                .is_some()
        );
    }

    /// 旧数据里的领域：直接改行（新代码不再造领域）。
    async fn mark_area(db: &Db, id: &str) {
        let id = id.to_owned();
        db.with_write_retry(move |ex| {
            let id = id.clone();
            Box::pin(async move {
                let mut row = ItemRow::filter_by_id(id.as_str())
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                    .expect("事项在");
                row.update()
                    .kind("area")
                    .standard(Some("每天都要有摘要".to_owned()))
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
        .unwrap();
    }

    /// 老办法：把定时写在目标行的定时列上（迁移要读它）。
    async fn legacy_schedule(db: &Db, job: CronJob) {
        let def = encode(&ScheduleDef::of(&job)).unwrap();
        db.with_write_retry(move |ex| {
            let def = def.clone();
            let id = job.id.to_string();
            let next = to_ts_opt(job.next_run_at);
            Box::pin(async move {
                let mut row = ItemRow::filter_by_id(id.as_str())
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?
                    .expect("目标在");
                row.update()
                    .schedule(Some(def))
                    .schedule_status(JobStatus::Active.as_str())
                    .next_run_at(next)
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
        .unwrap();
    }

    /// 迁移：目标行上的定时搬成 automations 的行（id、item 都沿用目标 id，触发历史不用改键），
    /// 目标那几列清掉；第二遍什么都不做；领域的标准写进提示词；没有定时的领域不动。
    #[tokio::test]
    async fn the_migration_moves_item_schedules_into_the_table_once() {
        let (db, _dir) = temp().await;
        for id in ["g-1", "a-1", "a-2"] {
            item(&db, id).await;
        }
        // 旧数据里的领域：行上 `kind = area`、带标准。
        for id in ["a-1", "a-2"] {
            mark_area(&db, id).await;
        }
        // 老办法：定时写在目标行上。
        legacy_schedule(&db, job("g-1", None)).await;
        let mut bare = job("a-1", None);
        bare.prompt = String::new();
        legacy_schedule(&db, bare).await;

        assert_eq!(migrate_schedules_into_automations(&db).await.unwrap(), 2);
        assert_eq!(
            migrate_schedules_into_automations(&db).await.unwrap(),
            0,
            "可重入"
        );
        db.read(|ex| {
            Box::pin(async move {
                let rows = ItemRow::all().exec(ex).await.map_err(map_toasty)?;
                assert!(
                    rows.iter().all(|row| row.schedule.is_none()),
                    "目标行上的定时清掉了"
                );
                Ok(())
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
        .unwrap();

        let repo = TursoAutomationRepo::new(db);
        let jobs = repo.list().await.unwrap();
        let ids: Vec<&str> = jobs.iter().map(|job| job.id.as_str()).collect();
        assert_eq!(ids, ["a-1", "g-1"]);
        let goal = repo
            .get(&CronJobId::from_raw("g-1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(goal.item, Some(ItemId::from_raw("g-1")));
        assert_eq!(goal.name, "晨间摘要");
        assert_eq!(goal.prompt, "整理今天的动态");
        let area = repo
            .get(&CronJobId::from_raw("a-1"))
            .await
            .unwrap()
            .unwrap();
        assert!(area.prompt.contains("每天都要有摘要"), "{}", area.prompt);
        assert!(
            repo.for_item(&ItemId::from_raw("a-2"))
                .await
                .unwrap()
                .is_empty(),
            "没有定时的领域不动"
        );
    }

    /// 跨重启（关闭并重新打开 aux.db）重复提交同一 request_key 返回同一条 automation，不产生重复行；
    /// 同一 request_key 换了内容哈希返回 Conflict；删掉后可再用该键；旧表 `put` 多条 NULL key 不冲突。
    #[tokio::test]
    async fn create_idempotent_deduplicates_across_reopen_and_rejects_hash_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");

        let db = Db::connect(&path).await.unwrap();
        let repo = TursoAutomationRepo::new(db.clone());
        // 多条无 request_key（NULL）的行可以共存。
        repo.put(job("null-1", None)).await.unwrap();
        repo.put(job("null-2", None)).await.unwrap();

        let created = repo
            .create_idempotent(job("auto-1", None), "req-1", "hash-a")
            .await
            .unwrap();
        assert!(matches!(&created, CronCreateOutcome::Created(j) if j.id.as_str() == "auto-1"));
        drop(repo);
        drop(db);

        // 模拟重启：全新打开同一个文件库。
        let db = Db::connect(&path).await.unwrap();
        let repo = TursoAutomationRepo::new(db);
        assert!(matches!(
            repo.lookup_request_key("req-1", "hash-a").await.unwrap(),
            Some(CronCreateOutcome::Deduplicated(j)) if j.id.as_str() == "auto-1"
        ));
        assert!(matches!(
            repo.create_idempotent(job("auto-2", None), "req-1", "hash-a")
                .await
                .unwrap(),
            CronCreateOutcome::Deduplicated(j) if j.id.as_str() == "auto-1"
        ));
        assert_eq!(
            repo.lookup_request_key("req-1", "hash-b").await.unwrap(),
            Some(CronCreateOutcome::Conflict)
        );
        assert_eq!(
            repo.create_idempotent(job("auto-3", None), "req-1", "hash-b")
                .await
                .unwrap(),
            CronCreateOutcome::Conflict
        );
        assert_eq!(repo.list().await.unwrap().len(), 3, "没有多建行");

        // 更新已有行不抹掉 request_key / request_hash。
        let mut updated = repo
            .get(&CronJobId::from_raw("auto-1"))
            .await
            .unwrap()
            .unwrap();
        updated.name = "改过名".into();
        repo.put(updated).await.unwrap();
        assert!(matches!(
            repo.lookup_request_key("req-1", "hash-a").await.unwrap(),
            Some(CronCreateOutcome::Deduplicated(j)) if j.name == "改过名"
        ));

        // 删掉后不再命中旧键。
        assert!(repo.remove(&CronJobId::from_raw("auto-1")).await.unwrap());
        assert_eq!(
            repo.lookup_request_key("req-1", "hash-a").await.unwrap(),
            None
        );
    }

    /// 旧库（automations 表没有 request_key / request_hash 两列且已有数据）打开时自动补列兼容。
    #[tokio::test]
    async fn migrates_legacy_automations_table_without_request_key_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aux.db");
        {
            let database = turso::Builder::new_local(&path.to_string_lossy())
                .build()
                .await
                .unwrap();
            let conn = database.connect().unwrap();
            conn.execute(
                r#"CREATE TABLE "automations" ("id" TEXT NOT NULL, "name" TEXT NOT NULL, "item_id" TEXT, "def" TEXT NOT NULL, "status" TEXT NOT NULL, "next_run_at" INTEGER NOT NULL, "last_error" TEXT, "created_at" INTEGER NOT NULL, "updated_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#,
                (),
            )
            .await
            .unwrap();
            let def = encode(&ScheduleDef::of(&job("legacy-1", None))).unwrap();
            conn.execute(
                "INSERT INTO automations (id, name, item_id, def, status, next_run_at, last_error, created_at, updated_at) VALUES (?, ?, NULL, ?, 'active', 0, NULL, 1, 1)",
                turso::params!["legacy-1", "老定时", def],
            )
            .await
            .unwrap();
            drop(conn);
            drop(database);
        }

        let db = Db::connect(&path).await.unwrap();
        let repo = TursoAutomationRepo::new(db);
        assert!(
            repo.get(&CronJobId::from_raw("legacy-1"))
                .await
                .unwrap()
                .is_some(),
            "旧行保留"
        );
        assert!(matches!(
            repo.create_idempotent(job("new-1", None), "rk-legacy", "h1")
                .await
                .unwrap(),
            CronCreateOutcome::Created(j) if j.id.as_str() == "new-1"
        ));
        assert!(matches!(
            repo.create_idempotent(job("new-2", None), "rk-legacy", "h1")
                .await
                .unwrap(),
            CronCreateOutcome::Deduplicated(j) if j.id.as_str() == "new-1"
        ));
    }
}

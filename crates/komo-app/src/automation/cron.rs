//! Durable 模式的 cron（`docs/storage-durable-d5.md` §4 W3b、决定 4 / 9）。
//!
//! 调度器（`komo_runtime::cron::CronScheduler`）只管「到期 → 重叠判定 → 占位 → 投出」；
//! 这里是 Durable 的**投出**：[`DurableCronTarget`] 实现 `CronTarget`。
//!
//! # 跨库幂等
//!
//! 触发记录（`cron_firings`）在 `aux.db`，会话在 `durable.db`——两个库没有同一个事务。靠预分配 ID：
//!
//! 1. 调度器先 `claim_firing`，**Session ID 随占位一起写进触发记录**；
//! 2. 目标一次 engine 提交建会话（`kind = cron`，`komo.agent` 带模型覆盖与 `maxRounds`）并受理第一条
//!    输入（`request_id = cron:{job}:{slot}`）——没有"会话建了、输入没进"的窗口；
//! 3. 回写触发记录的 Run。
//!
//! 崩在任何两步之间，重启后 [`recover`] 按触发记录里那个 Session ID 再投一次：会话已经存在就**跳过
//! 建会话**，只取回它的 Run。
//!
//! # 命令型 Job（决定 9）
//!
//! 不经模型、不建 harness run：先提交建会话，再 [`shell::run_command`] 直跑，最后提交一条 `shell.command`
//! write 落账（RunId = 那条 write submission 的 ID）。不做崩溃重放：崩在命令跑到一半，会话在而账里没有
//! submission，[`recover`] 把那一槽记成 `error`，不会把命令再跑一遍。

use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::cron::{CronFiring, CronJob, FiringStatus};
use komo_kernel::durable::storage::SubmissionQuery;
use komo_kernel::durable::{
    Content, ConversationId, ScanOrder, SessionKind, SessionRecord, SubmissionId, SubmissionStatus,
    legacy_ids,
};
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::{CronRepo, Shutdown};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::CronJobId;
use komo_kernel::types::tool::CancelToken;
use komo_runtime::cron::{CronError, CronTarget, FireSpec, FiredRef, firing_key, model_for};
use komo_runtime::durable::DurableError;
use komo_runtime::durable::harness::inbox::Admitted;
use komo_runtime::durable::harness::{InputEntry, SubmissionDraft, WhenBusy, WriteDraft};
use serde_json::{Value, json};

use super::{Automations, look_around, look_around_precheck};
use crate::chat::agent_env;
use crate::chat::sessions::{NewSession, create_in};
use crate::chat::submit::Landing;
use crate::chat::submit::shell::{self, SHELL_ENTRY};
use crate::durable::DurableCore;

/// cron 触发放置成的 entry 的 kind（`docs/storage-durable-d5.md` §2）。
pub(crate) const CRON_INPUT: &str = "cron.input";

/// 一分钟一扫（五字段表达式的精度就是分钟）。
const CRON_TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// 预检命令最多跑多久：调度器一轮里挨个等，一条卡住的预检会拖住后面的 Job。
const PRECHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Durable 的触发目标。
pub(crate) struct DurableCronTarget {
    automations: Arc<Automations>,
}

impl DurableCronTarget {
    pub fn new(automations: Arc<Automations>) -> Self {
        DurableCronTarget { automations }
    }
}

fn target_error(error: impl std::fmt::Display) -> CronError {
    CronError::Target(error.to_string())
}

/// 这个定时归哪个 bot：主动看看按 id，其余按建它的 bot；没记的、bot 已经删掉的归默认 bot。
pub(super) fn bot_of_job(config: &ConfigSnapshot, job: &CronJob) -> String {
    crate::builtin_jobs::agent_of_look_around_job(job.id.as_str())
        .or(job.bot.as_deref())
        .filter(|id| config.agent.get(id).is_some())
        .unwrap_or(&config.agent.default_bot)
        .to_owned()
}

/// 触发建出来的会话：`kind = cron`，`komo.agent` 带这个 Job 的覆盖。
fn new_session(config: &ConfigSnapshot, spec: &FireSpec) -> Result<NewSession, CronError> {
    let job = &spec.job;
    let mut new = NewSession::new(bot_of_job(config, job))
        .kind(SessionKind::Cron)
        .title(job.name.clone())
        .source(format!("cron:{}", job.id))
        // 每次定时运行（含主动看看）都是看不见的对话：结论投进主对话，过程在运行记录里看。
        .hidden_run();
    if let Some(dir) = &job.workdir {
        new = new.workdir(dir.display().to_string());
    }
    if let Some(model) = &job.model {
        let alias = agent_env::alias_of(config, model).ok_or_else(|| {
            CronError::Target(format!(
                "这个 Job 的模型覆盖（{}）不在当前 model_catalog 里，Durable 下只认目录里的 alias",
                model.model
            ))
        })?;
        new.doc.model = Some(alias);
    }
    new.doc.effort = spec.model.effort.as_ref().map(|effort| effort.to_string());
    new.doc.max_rounds = job.max_rounds;
    Ok(new)
}

/// 提示词型 Job 的首轮输入：声明了 `skills` 的，把那几份 SKILL.md 正文放在提示词前面
/// （`docs/komo_bot.md` §5.6「触发时把这些 SKILL.md 正文预载进首轮上下文」）。
///
/// 找不到或停用了的报错，这一槽记成 `error`：配置写了却悄悄不带，跑出来的结果跟预期不一样还看不出
/// 原因。停用按"不可被调用"算（`skill://` 也读不到它）。
fn with_skills(automations: &Automations, job: &CronJob) -> Result<String, CronError> {
    if job.skills.is_empty() {
        return Ok(job.prompt.clone());
    }
    let registry = automations.chats.skills.read().expect("skills 注册表");
    let config = automations.base.snapshot();
    let bot_dir = crate::bot_files::bot_dir_of(&config, &bot_of_job(&config, job));
    let own =
        crate::agent::skills::SkillRegistry::new(vec![crate::bot_files::own::skills_dir(&bot_dir)]);
    let mut text =
        String::from("这个定时任务预载了下面的 skill（SKILL.md 正文），做事时照它们来：\n");
    for name in &job.skills {
        let mine = own.inspect(name);
        if mine.is_none() && registry.is_disabled(name) {
            return Err(CronError::Target(format!(
                "预载的 skill `{name}` 已停用：在设置里启用，或从这个定时里去掉"
            )));
        }
        let Some(doc) = mine.or_else(|| registry.inspect(name)) else {
            return Err(CronError::Target(format!(
                "找不到预载的 skill `{name}`（skills 目录里没有这个名字）"
            )));
        };
        text.push_str(&format!(
            "\n<skill name=\"{name}\" path=\"{}\">\n{}\n</skill>\n",
            doc.skill.path.display(),
            doc.body.trim_end()
        ));
    }
    text.push_str("\n---\n\n");
    text.push_str(&job.prompt);
    Ok(text)
}

/// 条件等待触发的抬头：满足了，还是到截止还没满足。叫醒登记会话与退回普通 Cron 会话都带它——
/// 「CI 通过了继续发布」这类任务，模型必须分得清是条件满足还是超时兜底。
fn condition_header(job: &CronJob, deadline: bool) -> String {
    let what = if deadline {
        "到截止时间仍未满足"
    } else {
        "条件已满足"
    };
    let mut text = format!("[唤醒 · automation「{}」{what}]", job.name);
    if let Some(precheck) = &job.precheck {
        text.push_str(&format!("\n条件（预检）：{precheck}"));
    }
    if deadline && let Some(until) = job.until {
        text.push_str(&format!("\n截止：{until}"));
    }
    text
}

/// 条件等待叫醒登记会话时的正文：抬头，后面是登记时写的提示词。
fn wake_text(job: &CronJob, deadline: bool) -> String {
    let mut text = condition_header(job, deadline);
    if !job.prompt.trim().is_empty() {
        text.push_str(&format!("\n备注：{}", job.prompt.trim()));
    }
    text.push_str("\n（不值得转告就整段只回 NO_REPLY）");
    text
}

/// 触发放置成的输入 entry：`cron.input`，`data {job, slot}`（手动 run 没有 slot，带 `manual`）。
fn input_data(spec: &FireSpec, hash: &str) -> Value {
    let slot = spec.slot.map(|slot| slot.to_string());
    let mut data = json!({ "job": spec.job.id.as_str(), "slot": slot, "inputHash": hash });
    if spec.slot.is_none() {
        data["manual"] = json!(true);
    }
    data
}

impl DurableCronTarget {
    fn core(&self) -> Result<&Arc<DurableCore>, CronError> {
        self.automations.base.core().map_err(target_error)
    }

    /// 会话已经建过（重启后补投）：取回它的 Run。命令型 Job 崩在跑命令那一步时没有 submission——
    /// 不重跑，报错。
    async fn existing(
        &self,
        core: &DurableCore,
        record: &SessionRecord,
    ) -> Result<FiredRef, CronError> {
        let query = SubmissionQuery {
            conversation: Some(record.root_conversation),
            status: None,
            order: Some(ScanOrder::Ascending),
        };
        let page = core
            .storage
            .scan_submissions(&query, 1, None)
            .await
            .map_err(target_error)?;
        match page.items.first() {
            Some(first) => Ok(FiredRef {
                run: legacy_ids::run_id(first.id),
                deduplicated: true,
            }),
            None => Err(CronError::Target(
                "会话已经建了但没有受理任何输入（命令型 Job 在命令跑到一半时进程没了；不重放）"
                    .into(),
            )),
        }
    }

    async fn fire_prompt(
        &self,
        core: &Arc<DurableCore>,
        new: NewSession,
        spec: &FireSpec,
    ) -> Result<FiredRef, CronError> {
        let is_look_around = crate::builtin_jobs::agent_of_look_around_job(spec.job.id.as_str());
        let text = match is_look_around {
            Some(agent_id) => look_around::build_prompt(&self.automations, agent_id).await,
            // 条件等待退回到这里（登记会话不在了，或从终端登记的）：同样带上满足 / 超时的抬头。
            None if spec.job.once => format!(
                "{}\n\n{}",
                condition_header(&spec.job, spec.deadline),
                with_skills(&self.automations, &spec.job)?
            ),
            None => with_skills(&self.automations, &spec.job)?,
        };
        let hash = ContentHash::of_str(&text).to_string();
        let mut data = input_data(spec, &hash);
        if is_look_around.is_some() {
            data["lookAround"] = json!(true);
        }
        if !spec.job.skills.is_empty() {
            data["skills"] = json!(spec.job.skills);
        }
        let draft = SubmissionDraft::Input {
            content: Content::Text(text),
            entry: Some(InputEntry::new(CRON_INPUT, Some(data))),
            when_busy: WhenBusy::FollowUp,
            request_id: Some(spec.request_key.to_string()),
            internal: false,
        };
        let id = spec.session.to_string();
        let harness = core.harness.clone();
        core.engine.resume();
        let submission = core
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let record = create_in(tx, &new, &id).await?;
                    match harness
                        .admit_in_tx(tx, record.root_conversation, &draft)
                        .await?
                    {
                        Admitted::Id(submission) => Ok(submission),
                        Admitted::Busy => Err(DurableError::rejected("新会话受理时忙了")),
                    }
                })
            })
            .await
            .map_err(target_error)?;
        Ok(FiredRef {
            run: legacy_ids::run_id(submission),
            deduplicated: false,
        })
    }

    /// 跑定时自带的预检命令。环境取它归的那个 bot 的主对话，和触发建出来的会话同一个（[`bot_of_job`]）。
    async fn run_precheck(
        &self,
        job: &CronJob,
        command: &str,
    ) -> Result<Option<String>, CronError> {
        let core = self.core()?;
        let agent = bot_of_job(&self.automations.base.snapshot(), job);
        let (main, _) = core.main_session(&agent).await.map_err(target_error)?;
        let probe = shell::probe(
            &self.automations.chats,
            main.current_branch,
            command,
            job.workdir.as_deref(),
            PRECHECK_TIMEOUT,
        )
        .await
        .map_err(target_error)?;
        let said = if probe.last_line.is_empty() {
            String::new()
        } else {
            format!("：{}", probe.last_line)
        };
        match probe.exit_code {
            0 => Ok(None),
            // shell 的约定：126 不可执行、127 找不到命令。那是预检写坏了，不是「不必跑」。
            code @ (126 | 127) => Err(CronError::Target(format!("退出码 {code}{said}"))),
            code => Ok(Some(format!("退出码 {code}{said}"))),
        }
    }

    /// 条件等待（`--once`）：叫醒登记它的会话，不另起会话。会话不在了（删了、任务已停下）返回 `None`，
    /// 退回按普通 Cron 起一个看不见的会话，结论投进主对话。
    async fn fire_wake(
        &self,
        core: &Arc<DurableCore>,
        conversation: ConversationId,
        spec: &FireSpec,
    ) -> Result<Option<FiredRef>, CronError> {
        let text = wake_text(&spec.job, spec.deadline);
        let item = spec.job.item.as_ref().map(ToString::to_string);
        let submission = core
            .harness
            .wake_conversation(
                &core.engine,
                conversation,
                spec.job.id.as_str(),
                item.as_deref(),
                text,
                spec.request_key.to_string(),
            )
            .await
            .map_err(target_error)?;
        Ok(submission.map(|id| FiredRef {
            run: legacy_ids::run_id(id),
            deduplicated: false,
        }))
    }

    async fn fire_command(
        &self,
        core: &Arc<DurableCore>,
        new: NewSession,
        spec: &FireSpec,
        command: &str,
    ) -> Result<FiredRef, CronError> {
        let id = spec.session.to_string();
        let id_in = id.clone();
        let record = core
            .engine
            .commit(move |tx| Box::pin(async move { create_in(tx, &new, &id_in).await }))
            .await
            .map_err(target_error)?;

        let call = format!("shell-{}", uuid::Uuid::now_v7());
        let ran = shell::run_command(
            &self.automations.chats,
            record.current_branch,
            command,
            &call,
            &CancelToken::new(),
            shell::Limit::Default,
        )
        .await
        .map_err(target_error)?;
        let text = format!("!{command}");
        let hash = ContentHash::of_str(&text).to_string();
        let now_ms = (core.clock.now().as_nanosecond() / 1_000_000) as i64;
        let mut data = ran.data.clone();
        data["inputHash"] = json!(hash);
        data["job"] = json!(spec.job.id.as_str());
        if let Some(slot) = spec.slot {
            data["slot"] = json!(slot.to_string());
        }
        let entry = WriteDraft {
            kind: SHELL_ENTRY.to_owned(),
            model: Some(vec![komo_kernel::durable::Message::user(
                shell::model_text(command, &ran.view),
                now_ms,
            )]),
            data: Some(data),
            head: None,
            edits: None,
        };
        let accepted = core
            .land(
                &id,
                SubmissionDraft::Write {
                    entry,
                    request_id: Some(spec.request_key.to_string()),
                },
                Landing {
                    hash,
                    text,
                    reject_when_busy: false,
                    model: None,
                    interject: false,
                },
            )
            .await
            .map_err(target_error)?;
        Ok(FiredRef {
            run: accepted.run,
            deduplicated: accepted.deduplicated,
        })
    }
}

#[async_trait]
impl CronTarget for DurableCronTarget {
    async fn fire(&self, spec: FireSpec) -> Result<FiredRef, CronError> {
        let core = self.core()?;
        let id = spec.session.to_string();
        // 会话已经存在 = 上一次已经建过（重启幂等）：只取回 Run，不再建。
        if let Some(record) = core.storage.session(&id).await.map_err(target_error)? {
            return self.existing(core, &record).await;
        }
        if let Some(conversation) = spec.job.wake
            && let Some(fired) = self.fire_wake(core, conversation, &spec).await?
        {
            return Ok(fired);
        }
        let new = new_session(&self.automations.base.snapshot(), &spec)?;
        match spec.job.command.clone() {
            Some(command) => self.fire_command(core, new, &spec, &command).await,
            None => self.fire_prompt(core, new, &spec).await,
        }
    }

    /// 预检（不调模型）：主动看看没有新东西或已降频时跳过这一槽；别的 Job 带了 `precheck` 命令的，退出码
    /// 不是 0 就跳过。
    async fn precheck(
        &self,
        job: &CronJob,
        now: jiff::Timestamp,
    ) -> Result<Option<String>, CronError> {
        match crate::builtin_jobs::agent_of_look_around_job(job.id.as_str()) {
            Some(agent) => Ok(look_around_precheck::precheck(&self.automations, agent, now).await),
            None => match &job.precheck {
                Some(command) => self.run_precheck(job, command).await,
                None => Ok(None),
            },
        }
    }

    /// 重叠判定：Durable 没有 `runs` 表，按触发记录里的 Run 对应的 submission 有没有结算来判。
    /// `skipped` / `ok` / `error` 的记录都不算；`queued` / `waiting` 的看 submission——结算了就不算
    /// （回写状态的看客可能还差一步）；没有 Run 的 `queued` 记录（占位之后还没投出）算没结束。
    async fn has_unfinished(
        &self,
        jobs: &dyn CronRepo,
        job: &CronJobId,
    ) -> Result<bool, CronError> {
        let core = self.core()?;
        for firing in jobs.unfinished_firings(job).await? {
            let Some(run) = &firing.run else {
                return Ok(true);
            };
            let Some(id) = legacy_ids::submission_of(run) else {
                continue;
            };
            if !settled(core, id).await {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

async fn settled(core: &DurableCore, id: SubmissionId) -> bool {
    matches!(
        core.storage.submission(id).await,
        Ok(Some(record)) if matches!(
            record.status(),
            SubmissionStatus::Done | SubmissionStatus::Unanswered
        )
    )
}

impl Automations {
    /// 按**当前**快照造 Durable 的触发目标。
    pub fn durable_cron_target(self: &Arc<Self>) -> Arc<dyn CronTarget> {
        Arc::new(DurableCronTarget::new(Arc::clone(self)))
    }

    /// 按**当前**快照造一个 Cron 调度器。
    pub fn cron_scheduler(self: &Arc<Self>) -> komo_runtime::cron::CronScheduler {
        let target = self.durable_cron_target();
        komo_runtime::cron::CronScheduler::new(
            Arc::clone(&self.base.cron),
            target,
            Arc::clone(&self.base.clock),
            Arc::new(komo_runtime::cron::JiffZoneResolver::new()),
            self.base.snapshot().model.clone(),
        )
    }

    /// 这一轮扫描投出去的每一次触发都找个人盯着。
    pub async fn watch_fired(self: &Arc<Self>, fired: &[komo_runtime::cron::Fired]) {
        for one in fired {
            let job = self.base.cron.get(&one.job).await.ok().flatten();
            match job {
                Some(job) => self.watch_cron_run(one, &job, true),
                None => tracing::debug!(job = %one.job, "触发之后这个 Job 不在了，不盯了"),
            }
        }
    }

    /// 盯一次触发。`scheduled = false` 是手动 run：它没有触发记录，不回写状态。
    pub fn watch_cron_run(
        self: &Arc<Self>,
        fired: &komo_runtime::cron::Fired,
        job: &CronJob,
        scheduled: bool,
    ) {
        let watched = super::watch::Watched::of(fired, job, scheduled);
        super::cron_watch::watch(Arc::clone(self), watched);
    }
}

/// 启动补做：触发记录还在 `queued` / `waiting` 的——有 Run 的重挂看客；有 Session 没有 Run 的按
/// 预分配的 Session ID 再投一次；连 Session 都没有的记成 `error`。
pub(crate) async fn recover(automations: &Arc<Automations>) {
    let jobs = match automations.base.cron.list().await {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::warn!(%error, "读不出 cron 清单，重启后的触发补做没做成");
            return;
        }
    };
    for job in jobs {
        let firings = match automations.base.cron.firings(&job.id, 20).await {
            Ok(firings) => firings,
            Err(error) => {
                tracing::warn!(%error, job = %job.id, "读不出触发记录");
                continue;
            }
        };
        for firing in firings {
            if matches!(firing.status, FiringStatus::Queued | FiringStatus::Waiting) {
                recover_one(automations, &job, firing).await;
            }
        }
    }
}

async fn recover_one(automations: &Arc<Automations>, job: &CronJob, firing: CronFiring) {
    let (session, run) = match (firing.session.clone(), firing.run.clone()) {
        (Some(session), Some(run)) => (session, run),
        (Some(session), None) => {
            let spec = FireSpec {
                job: job.clone(),
                session: session.clone(),
                request_key: firing_key(&job.id, firing.scheduled_at),
                model: model_for(job, &automations.base.snapshot().model),
                slot: Some(firing.scheduled_at),
                at: automations.base.clock.now(),
                deadline: job.is_deadline_slot(firing.scheduled_at),
            };
            match automations.durable_cron_target().fire(spec).await {
                Ok(fired) => {
                    let _ = automations
                        .base
                        .cron
                        .update_firing(CronFiring {
                            run: Some(fired.run.clone()),
                            ..firing.clone()
                        })
                        .await;
                    tracing::info!(job = %job.id, run = %fired.run, "补投了崩在中途的触发");
                    (session, fired.run)
                }
                Err(error) => {
                    let _ = automations
                        .base
                        .cron
                        .update_firing(CronFiring {
                            status: FiringStatus::Error,
                            error: Some(error.to_string()),
                            ..firing
                        })
                        .await;
                    return;
                }
            }
        }
        (None, _) => {
            let _ = automations
                .base
                .cron
                .update_firing(CronFiring {
                    status: FiringStatus::Error,
                    error: Some("占位之后进程没了，没有记下会话；这一槽不补跑".into()),
                    ..firing
                })
                .await;
            return;
        }
    };
    let fired = komo_runtime::cron::Fired {
        job: job.id.clone(),
        job_version: firing.job_version,
        run,
        session,
        scheduled_at: firing.scheduled_at,
        deduplicated: true,
    };
    automations.watch_cron_run(&fired, job, true);
}

/// 起 cron：先补做上一代没做完的，再一分钟一扫。
///
/// 按固定节拍扫（`interval`），不是「扫完再睡一分钟」：后者让一轮的耗时（预检最长 60 秒）直接加到周期上，
/// 每分钟一次的槽每轮都迟到。一轮超过一个节拍时下一轮紧接着开始（`Delay`），不补扫错过的节拍。
pub(crate) fn spawn(automations: &Arc<Automations>, shutdown: &Shutdown) {
    let automations = Arc::clone(automations);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        recover(&automations).await;
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + CRON_TICK, CRON_TICK);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            beat.tick().await;
            if shutdown.is_cancelled() {
                return;
            }
            match automations.cron_scheduler().tick().await {
                Ok(tick) => {
                    if !tick.fired.is_empty() {
                        tracing::info!(fired = tick.fired.len(), "定时任务已入队");
                    }
                    automations.watch_fired(&tick.fired).await;
                }
                Err(error) => tracing::warn!(%error, "Cron 这一轮扫描失败"),
            }
        }
    });
}

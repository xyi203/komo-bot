//! Automation 子系统（`docs/crate.md` §3–§5、`docs/lean.md` §2.2）：
//! 一次性唤醒（`--after|--at`）、重复定时（`--every|--cron`、含条件等待 `--precheck --once --until`）、
//! 内置 Tidy-up 清单与开关、Cron 触发与终态看客。
//!
//! 内置自动化的业务也在这里：主动看看（`look_around`、`look_around_precheck`）与每日整理（`tidy_up`）。
//! 它们要改 bot 配置的那一小块（`bot::look_around::set`）归 `bot`，作业标识的纯判定在
//! `crate::builtin_jobs`。
//!
//! 对外提供 [`Automations`]（`App::automations()`）；内部模块（`summary`、`schedule`、`watch`、`cron`、`cron_watch`）
//! 只在 crate 内可见（除集成测试需要的 `Automations::durable_cron_target`）。

pub(crate) mod cron;
pub(crate) mod cron_watch;
pub mod look_around;
pub mod look_around_precheck;
#[cfg(test)]
mod look_around_precheck_tests;
pub mod schedule;
pub(crate) mod summary;
pub mod tidy_up;
#[cfg(test)]
mod tidy_up_tests;
pub(crate) mod watch;

use std::sync::Arc;

use komo_kernel::cron::{CronJob, JobStatus};
use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::durable::{InputState, SessionKind, SubmissionKind, legacy_ids};
use komo_kernel::protocol::background::RunReceiptKind;
use komo_kernel::protocol::http::{
    AutomationCreateRequest, AutomationDetail, AutomationListResponse, AutomationRun,
    AutomationRunsResponse, AutomationSummary, BOT_MESSAGE_ENTRY, BOT_REPLY_ENTRY, CallerIdentity,
    CommandReply, ErrorCode, ScheduleSpec, TidyUpSetRequest,
};
use komo_kernel::traits::CronCreateOutcome;
use komo_kernel::types::agent::{MemoryMode, SandboxMode};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::handle::parse_handle;
use komo_kernel::types::ids::{CronJobId, ItemId, RunId, SessionId};
use komo_kernel::types::item::ItemError;
use komo_runtime::durable::harness::CliCaller;
use komo_runtime::durable::harness::orchestration::automation::{
    self, AutomationRecord, AutomationRequest, AutomationState, AutomationWhen,
};
use komo_store::{NewRunReceipt, TursoRunReceiptRepo};

use crate::base::Base;
use crate::chat::Chats;
use crate::chat::sessions::time_of;
use crate::chat::{SessionError, agent_env};
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};
use crate::item_manager::{Caller as ItemCaller, ItemFailure};

pub(crate) use summary::{cron_summary, summaries, tidy_summary, wake_summary};

/// Automation 子系统的操作门面。
pub struct Automations {
    pub(crate) base: Arc<Base>,
    pub(crate) chats: Arc<Chats>,
}

impl Automations {
    pub fn new(base: Arc<Base>, chats: Arc<Chats>) -> Self {
        Self { base, chats }
    }

    pub async fn list(&self, all: bool) -> OperationResult<AutomationListResponse> {
        Ok(AutomationListResponse {
            automations: summary::summaries(self, all).await?,
        })
    }

    /// `komo tidy-up set --on|--off`：改 `[agents.<id>] tidy_up`，热重载生效。
    pub async fn set_tidy_up(
        self: &Arc<Self>,
        request: TidyUpSetRequest,
    ) -> OperationResult<CommandReply> {
        refuse_if_bot_turn(&self.base, request.caller.as_ref(), "改整理的设置").await?;
        let snapshot = self.base.snapshot();
        let profile = match request
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(wanted) => snapshot
                .agent
                .resolve_ref(wanted)
                .map_err(|err| OperationError::invalid(err.to_string()))?
                .clone(),
            None => snapshot.agent.default_profile().clone(),
        };
        tidy_up::set_enabled(self, &profile.id, request.enabled)
            .await
            .map_err(OperationError::invalid)?;
        Ok(CommandReply {
            handle: None,
            text: if request.enabled {
                format!("已开启 {} 的 Tidy-up", profile.name)
            } else {
                format!("已关闭 {} 的 Tidy-up", profile.name)
            },
        })
    }

    pub async fn create(&self, request: AutomationCreateRequest) -> OperationResult<CommandReply> {
        let given = [
            request.after_secs.is_some(),
            request.at.is_some(),
            request.every.is_some(),
            request.cron.is_some(),
        ]
        .into_iter()
        .filter(|given| *given)
        .count();
        if given != 1 {
            return Err(OperationError::invalid(
                "时间要给一个：一次性用 after（20m）或 at（RFC3339 时刻），重复用 every（1h）或 cron",
            ));
        }
        if request.after_secs.is_some() || request.at.is_some() {
            if request.precheck.is_some() {
                return Err(OperationError::invalid(
                    "precheck 只用在重复的定时上（every / cron）：一次性的到点就该叫醒你",
                ));
            }
            if request.once || request.until.is_some() {
                return Err(OperationError::invalid(
                    "once / until 只用在重复的定时上（every / cron 加 precheck）",
                ));
            }
            return self.create_once(request).await;
        }
        if request.once
            && request
                .precheck
                .as_deref()
                .is_none_or(|c| c.trim().is_empty())
        {
            return Err(OperationError::invalid(
                "--once 要配 --precheck：预检第一次通过就触发一次，没有条件就是 --after / --at",
            ));
        }
        self.create_recurring(request).await
    }

    async fn create_once(&self, request: AutomationCreateRequest) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let Some(identity) = &request.caller else {
            return Err(OperationError::invalid(
                "一次性 automation 要在 komo 起的那一轮的 shell 里登记（到点叫醒的就是那个会话）；\
                 终端里要定时做事用 --every / --cron",
            ));
        };
        let caller = resolve_caller(core, identity).await?;
        let when = match (request.after_secs, &request.at) {
            (Some(secs), _) => {
                AutomationWhen::After(i64::try_from(secs).unwrap_or(i64::MAX / 2_000) * 1000)
            }
            (None, Some(at)) => {
                let at: jiff::Timestamp = at.parse().map_err(|error| {
                    OperationError::invalid(format!(
                        "--at `{at}` 看不懂（{error}）：写带时区的时刻，例如 2026-12-06T09:00:00+08:00"
                    ))
                })?;
                AutomationWhen::At(at.as_millisecond())
            }
            (None, None) => unreachable!("调用方已经核对过恰好给了一个"),
        };
        let reply = core
            .harness
            .automation_create(
                &core.engine,
                &caller,
                AutomationRequest {
                    when,
                    note: request.prompt.trim().to_owned(),
                    title: request
                        .title
                        .clone()
                        .filter(|title| !title.trim().is_empty()),
                    item: request.item.clone(),
                    command: request.command.clone(),
                },
                request.request_key.as_str().to_owned(),
            )
            .await
            .map_err(SessionError::from)?;
        if reply.is_error {
            return Err(OperationError::new(ErrorCode::Denied, reply.text));
        }
        let handle = komo_runtime::durable::harness::handle_of(&reply);
        if let Some(handle) = &handle {
            let detail = match (request.after_secs, &request.at) {
                (Some(secs), _) if secs >= 3600 && secs % 3600 == 0 => {
                    format!("{} 小时后", secs / 3600)
                }
                (Some(secs), _) if secs >= 60 => format!("{} 分钟后", secs / 60),
                (Some(secs), _) => format!("{secs} 秒后"),
                (None, Some(at)) => at.clone(),
                (None, None) => String::new(),
            };
            let title = request
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    request
                        .prompt
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(30)
                        .collect()
                });
            remember_receipt(
                &self.base,
                Some(identity),
                request.request_key.as_str(),
                RunReceiptKind::Automation,
                handle,
                &title,
                &detail,
            )
            .await;
        }
        Ok(CommandReply {
            handle,
            text: reply.text,
        })
    }

    async fn create_recurring(
        &self,
        request: AutomationCreateRequest,
    ) -> OperationResult<CommandReply> {
        let hash = ContentHash::of_json(&request).map_err(internal)?;
        if let Some(found) = self
            .base
            .cron
            .lookup_request_key(request.request_key.as_str(), hash.as_str())
            .await
            .map_err(internal)?
        {
            return match found {
                CronCreateOutcome::Created(job) | CronCreateOutcome::Deduplicated(job) => {
                    Ok(recurring_reply(&job))
                }
                CronCreateOutcome::Conflict => {
                    Err(request_key_conflict(request.request_key.as_str()))
                }
            };
        }
        let schedule = match (&request.every, &request.cron) {
            (Some(every), _) => every_to_cron(
                every,
                request
                    .precheck
                    .as_deref()
                    .is_some_and(|command| !command.trim().is_empty()),
            )
            .map_err(OperationError::invalid)?,
            (None, Some(cron)) if cron.trim_start().starts_with("@at") => {
                return Err(OperationError::invalid(
                    "--cron 写五字段表达式；只响一次的用 --at <时刻>",
                ));
            }
            (None, Some(cron)) => cron.trim().to_owned(),
            (None, None) => unreachable!("调用方已经核对过恰好给了一个"),
        };
        if request.prompt.trim().is_empty() {
            return Err(OperationError::invalid(
                "重复的 automation 要写每次触发做什么：提示词从 --note 或 stdin 给",
            ));
        }
        let item = request.item.as_deref().map(ItemId::from_raw);
        if let Some(item) = &item {
            self.base.items.get(item).await.map_err(item_failure)?;
        }
        require_evidence(&self.base, request.caller.as_ref(), "automation.create").await?;
        let precheck = request
            .precheck
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty());
        if precheck.is_some() {
            precheck_stays_in_sandbox(&self.base, request.caller.as_ref()).await?;
        }
        let title = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let line = request.prompt.trim().lines().next().unwrap_or_default();
                let clipped: String = line.chars().take(30).collect();
                if clipped.is_empty() {
                    "automation".into()
                } else {
                    clipped
                }
            });
        let until = request
            .until
            .as_deref()
            .map(|raw| parse_until(raw, self.base.clock.now()))
            .transpose()
            .map_err(OperationError::invalid)?;
        let id = CronJobId::from_raw(
            komo_kernel::types::ids::uuid_v7_at(self.base.clock.now()).to_string(),
        );
        let mut job = schedule::build_job(
            self,
            id,
            item,
            &title,
            None,
            None,
            &ScheduleSpec {
                schedule: Some(schedule),
                timezone: request.timezone.clone(),
                prompt: Some(request.prompt.trim().to_owned()),
                precheck: precheck.map(str::to_owned),
                ..ScheduleSpec::default()
            },
        )?;
        if let Some(identity) = &request.caller {
            job.bot = Some(caller_bot(&self.base, identity).await?);
        }
        if request.once || until.is_some() {
            job.once = request.once;
            job.until = until;
            // 条件等待叫醒的是登记它的会话；终端里登记（没有调用方）就退回普通 Cron 的投递。
            if request.once
                && let Some(identity) = &request.caller
            {
                let caller = resolve_caller(self.base.core()?, identity).await?;
                job.wake = Some(caller.conversation);
            }
            // 截止与一次触发会改下一个槽位：重算。
            let zones = komo_runtime::cron::JiffZoneResolver::new();
            job.advance(self.base.clock.now(), &zones)
                .map_err(|error| OperationError::invalid(error.to_string()))?;
        }
        let (job, created) = match self
            .base
            .cron
            .create_idempotent(job, request.request_key.as_str(), hash.as_str())
            .await
            .map_err(OperationError::from)?
        {
            CronCreateOutcome::Created(job) => (job, true),
            CronCreateOutcome::Deduplicated(job) => (job, false),
            CronCreateOutcome::Conflict => {
                return Err(request_key_conflict(request.request_key.as_str()));
            }
        };
        let summary = cron_summary(&job);
        let reply = recurring_reply(&job);
        if created {
            // 这一轮回复下面出一行「建了定时：…」（`docs/redesign-product.md` §4.2）。
            remember_receipt(
                &self.base,
                request.caller.as_ref(),
                request.request_key.as_str(),
                RunReceiptKind::Automation,
                &summary.id,
                &job.name,
                &summary.schedule,
            )
            .await;
        }
        Ok(reply)
    }

    pub async fn show(&self, id: &str) -> OperationResult<AutomationDetail> {
        Ok(match self.find(id).await? {
            Found::Wake(record) => {
                let origin = format!(
                    "登记于 Run {}：{}",
                    record.origin.run, record.origin.command
                );
                AutomationDetail {
                    summary: wake_summary(self, &record).await?,
                    prompt: record.note.clone(),
                    precheck: None,
                    origin: Some(origin),
                    trigger_once: false,
                    until: None,
                }
            }
            Found::Cron(job) => AutomationDetail {
                summary: cron_summary(&job),
                prompt: job.command.clone().unwrap_or_else(|| job.prompt.clone()),
                precheck: job.precheck.clone(),
                origin: None,
                trigger_once: job.once,
                until: job.until,
            },
            Found::TidyUp(agent) => {
                let listed = tidy_up::listed(self)
                    .into_iter()
                    .find(|listed| listed.agent == agent)
                    .unwrap_or(tidy_up::Listed {
                        name: self
                            .base
                            .snapshot()
                            .agent
                            .get(&agent)
                            .map(|p| p.name.clone())
                            .unwrap_or_else(|| agent.clone()),
                        agent: agent.clone(),
                        next_ms: None,
                    });
                AutomationDetail {
                    summary: tidy_summary(listed),
                    prompt:
                        "内置：每天一次，Agent 空闲时整理 MEMORY.md（合并重复、退休过期、细节挪到主题文件），\
                         被移走的进 memory/archive.md；在网页的 bot 设置里关掉。"
                            .into(),
                    precheck: None,
                    origin: None,
                    trigger_once: false,
                    until: None,
                }
            }
        })
    }

    pub async fn remove(
        &self,
        id: &str,
        session: Option<&SessionId>,
        run: Option<&RunId>,
    ) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let found = self.find(id).await?;
        match found {
            Found::Wake(record) => {
                let scope = match session {
                    Some(session) => Some(core.session(session.as_str()).await?.current_branch),
                    None => None,
                };
                let reply = core
                    .harness
                    .automation_cancel(&core.engine, scope, &record.handle())
                    .await
                    .map_err(SessionError::from)?;
                if reply.is_error {
                    return Err(OperationError::new(ErrorCode::Denied, reply.text));
                }
                Ok(CommandReply {
                    handle: Some(record.handle()),
                    text: reply.text,
                })
            }
            Found::TidyUp(agent) => Err(OperationError::invalid(format!(
                "{agent} 的 Tidy-up 是内置项，不能删：在网页的 bot 设置里关掉"
            ))),
            Found::Cron(job) => {
                if crate::builtin_jobs::is_builtin_job(job.id.as_str()) {
                    return Err(OperationError::new(
                        ErrorCode::Denied,
                        "内置的定时不能删：在网页的 bot 设置里关掉主动看看",
                    ));
                }
                let caller =
                    session
                        .cloned()
                        .zip(run.cloned())
                        .map(|(session, run)| CallerIdentity {
                            session,
                            run,
                            call: None,
                        });
                require_evidence(&self.base, caller.as_ref(), "automation.remove").await?;
                self.base.cron.remove(&job.id).await.map_err(internal)?;
                Ok(CommandReply {
                    handle: Some(job.id.to_string()),
                    text: format!("已去掉 #{}「{}」", job.id, job.name),
                })
            }
        }
    }

    /// 暂停或继续一条重复的定时。继续时从现在起重算下一次，停着的那些不补。
    pub async fn set_enabled(&self, id: &str, enabled: bool) -> OperationResult<AutomationSummary> {
        let mut job = match self.find(id).await? {
            Found::Cron(job) if !crate::builtin_jobs::is_builtin_job(job.id.as_str()) => job,
            Found::Wake(_) => {
                return Err(OperationError::invalid(
                    "只响一次的定时不能暂停：不要了就删掉",
                ));
            }
            _ => return Err(OperationError::invalid("内置的定时不能暂停")),
        };
        if job.status == JobStatus::Done {
            return Err(OperationError::invalid("这个定时已经结束了"));
        }
        if enabled {
            job.status = JobStatus::Active;
            let zones = komo_runtime::cron::JiffZoneResolver::new();
            job.advance(self.base.clock.now(), &zones)
                .map_err(|error| OperationError::invalid(error.to_string()))?;
        } else {
            job.status = JobStatus::Paused;
        }
        self.base
            .cron
            .advance(&job.id, job.next_run_at, job.status, job.last_error.clone())
            .await
            .map_err(internal)?;
        Ok(cron_summary(&job))
    }

    pub async fn run(self: &Arc<Self>, id: &str) -> OperationResult<CommandReply> {
        let job = match self.find(id).await? {
            Found::Cron(job) => job,
            Found::TidyUp(agent) => {
                let text = tidy_up::run_once(self, &agent, true)
                    .await
                    .map_err(OperationError::invalid)?;
                return Ok(CommandReply {
                    handle: Some(format!("tidy-up:{agent}")),
                    text,
                });
            }
            Found::Wake(_) => {
                return Err(OperationError::invalid(
                    "一次性的 automation 不能 run：等它到点，或去掉之后重建",
                ));
            }
        };
        let fired = schedule::run_now(self, &job.id).await?;
        Ok(CommandReply {
            handle: Some(job.id.to_string()),
            text: format!(
                "已触发 #{}：会话 {}（Run {}）",
                job.id, fired.session, fired.run
            ),
        })
    }

    pub async fn runs(&self, id: &str) -> OperationResult<AutomationRunsResponse> {
        let runs = match self.find(id).await? {
            Found::Wake(record) => match record.state {
                AutomationState::Fired { at } => vec![AutomationRun {
                    at: time_of(at),
                    status: "fired".into(),
                    session: wake_summary(self, &record).await?.session,
                    run: None,
                    error: None,
                }],
                _ => Vec::new(),
            },
            Found::TidyUp(_) => Vec::new(),
            Found::Cron(job) => self
                .base
                .cron
                .firings(&job.id, 20)
                .await
                .map_err(internal)?
                .into_iter()
                .map(|firing| AutomationRun {
                    at: firing.scheduled_at,
                    status: format!("{:?}", firing.status).to_lowercase(),
                    session: firing.session,
                    run: firing.run,
                    error: firing.error,
                })
                .collect(),
        };
        Ok(AutomationRunsResponse { runs })
    }

    async fn find(&self, raw: &str) -> OperationResult<Found> {
        let core = self.base.core()?;
        let wanted = raw.trim().trim_start_matches('#');
        if let Some(agent_ref) = wanted.strip_prefix("tidy-up:") {
            let profile = self
                .base
                .snapshot()
                .agent
                .resolve_ref(agent_ref)
                .map_err(|err| OperationError::not_found(err.to_string()))?
                .clone();
            return Ok(Found::TidyUp(profile.id));
        }
        let candidates = parse_handle(wanted);
        let wakes = automation::list(&*core.storage)
            .await
            .map_err(SessionError::from)?;
        let mut hit: Vec<&AutomationRecord> = wakes
            .iter()
            .filter(|record| candidates.contains(&record.id))
            .collect();
        if hit.len() == 1 {
            return Ok(Found::Wake(hit.remove(0).clone()));
        }
        let jobs = self.base.cron.list().await.map_err(internal)?;
        let mut matched: Vec<&CronJob> = jobs
            .iter()
            .filter(|job| job.id.as_str() == wanted)
            .collect();
        if matched.is_empty() && wanted.len() >= 4 {
            matched = jobs
                .iter()
                .filter(|job| job.id.as_str().starts_with(wanted))
                .collect();
        }
        if matched.len() == 1 {
            return Ok(Found::Cron(matched.remove(0).clone()));
        }
        Err(OperationError::not_found(format!(
            "automation #{wanted}（tools.task 的 list 看现有的）"
        )))
    }
}

enum Found {
    Wake(AutomationRecord),
    Cron(CronJob),
    /// 内置的 Tidy-up，值是 Agent 名。
    TidyUp(String),
}

fn internal(error: impl std::fmt::Display) -> OperationError {
    OperationError::new(ErrorCode::Internal, error.to_string())
}

fn request_key_conflict(key: &str) -> OperationError {
    OperationError::new(
        ErrorCode::RequestKeyConflict,
        format!("请求键 {key} 上一次对应的是另一份内容"),
    )
}

fn recurring_reply(job: &CronJob) -> CommandReply {
    let summary = cron_summary(job);
    CommandReply {
        text: format!(
            "已登记 #{}「{}」（{}）",
            summary.id, job.name, summary.schedule
        ),
        handle: Some(summary.id),
    }
}

/// `--every 10m|1h|1d` 转成五字段表达式。五字段表达式表达不了的间隔（不能整除的分钟、跨天的小时）拒绝，
/// 报错说明改用 `--cron`。不短于 10 分钟；带 `--precheck` 的允许到 1 分钟（预检不通过不叫模型，成本低）。
pub(crate) fn every_to_cron(raw: &str, precheck: bool) -> Result<String, String> {
    let raw = raw.trim();
    let split = raw
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map_or(raw.len(), |(at, _)| at);
    let (digits, unit) = raw.split_at(split);
    let n: u32 = digits.parse().map_err(|_| {
        format!("--every `{raw}` 看不懂：写 10m、2h、1d 这样的；复杂的节奏用 --cron")
    })?;
    let shortest = if precheck { 1 } else { 10 };
    match unit {
        "m" | "min" if n < shortest => Err(if precheck {
            "--every 不短于 1 分钟".into()
        } else {
            "--every 不短于 10 分钟；要更勤地盯一个条件，加 --precheck（带预检的最短 1 分钟）"
                .into()
        }),
        "m" | "min" if n < 60 && 60 % n == 0 => Ok(format!("*/{n} * * * *")),
        "m" | "min" => Err(format!(
            "--every {raw} 在五字段表达式里不均匀（{n} 分钟不能整除一小时）：用 1m、2m、5m、10m、15m、20m、30m，或者写 --cron"
        )),
        "h" if n >= 1 && n < 24 && 24 % n == 0 => Ok(if n == 1 {
            "0 * * * *".into()
        } else {
            format!("0 */{n} * * *")
        }),
        "h" => Err(format!(
            "--every {raw} 不均匀：小时数要能整除 24（1、2、3、4、6、8、12），或者写 --cron"
        )),
        "d" if n == 1 => Ok("0 0 * * *".into()),
        "d" => Err("--every 的天数只认 1d（每天 0 点）；别的节奏写 --cron".into()),
        _ => Err(format!(
            "--every `{raw}` 看不懂：写 10m、2h、1d 这样的；复杂的节奏用 --cron"
        )),
    }
}

/// `--until`：RFC 3339 时刻，或 `30m` / `2h` / `1d` 这样从现在算起的时长。必须在未来。
pub(crate) fn parse_until(raw: &str, now: jiff::Timestamp) -> Result<jiff::Timestamp, String> {
    let raw = raw.trim();
    let split = raw
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map_or(raw.len(), |(at, _)| at);
    let (digits, unit) = raw.split_at(split);
    let relative = match (digits.parse::<i64>(), unit) {
        (Ok(n), "m" | "min") => Some(n * 60),
        (Ok(n), "h") => Some(n * 3600),
        (Ok(n), "d") => Some(n * 86_400),
        _ => None,
    };
    let at = match relative {
        Some(secs) => now + jiff::SignedDuration::from_secs(secs),
        None => raw.parse::<jiff::Timestamp>().map_err(|error| {
            format!(
                "--until `{raw}` 看不懂（{error}）：写 RFC 3339 时刻（带时区），或 30m、2h、1d 这样的时长"
            )
        })?,
    };
    if at <= now {
        return Err(format!("--until `{raw}` 已经过去了"));
    }
    Ok(at)
}

/// 预检命令在默认 bot 的环境里原样执行，不经模型。登记它的是另一个受限沙箱里的 bot 时拒绝：
/// 否则它借一条预检就能跑出自己的沙箱。
async fn precheck_stays_in_sandbox(
    base: &Base,
    caller: Option<&CallerIdentity>,
) -> OperationResult<()> {
    let Some(identity) = caller else {
        return Ok(());
    };
    let agent = base
        .core()?
        .storage
        .session(identity.session.as_str())
        .await
        .map_err(internal)?
        .and_then(|session| session.agent);
    let snapshot = base.snapshot();
    let profile = agent.as_deref().and_then(|id| snapshot.agent.get(id));
    match profile {
        Some(profile)
            if leaves_sandbox(&profile.id, profile.sandbox, &snapshot.agent.default_bot) =>
        {
            Err(OperationError::new(
                ErrorCode::Denied,
                format!(
                    "{} 在受限沙箱里，不能登记 --precheck：它被删掉以后，预检命令会改由默认 bot 在沙箱外执行。\
                     去掉它，或请用户在终端里登记",
                    profile.name
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// `bot` 删掉以后预检改由 `default_bot` 执行（`cron::bot_of_job`），会不会因此跑出它自己的沙箱。
fn leaves_sandbox(bot: &str, sandbox: SandboxMode, default_bot: &str) -> bool {
    bot != default_bot && sandbox != SandboxMode::Full
}

// 下面几个轻量辅助在 `runtime` / `bot` / `item` / `worker` 迁入 `app/` 前就地承接，
// 避免反向依赖接入层或改动其他并行迁移中的子系统文件。

async fn resolve_caller(
    core: &DurableCore,
    identity: &CallerIdentity,
) -> OperationResult<CliCaller> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        OperationError::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(CliCaller {
        conversation: session.current_branch,
        run,
    })
}

/// 调用方是哪个 bot；worker 算派它的那个。
async fn caller_bot(base: &Base, identity: &CallerIdentity) -> OperationResult<String> {
    let core = base.core()?;
    let session = core.session(identity.session.as_str()).await?;
    let snapshot = base.snapshot();
    let resolved =
        agent_env::resolve(base, &*core.storage, session.current_branch, &snapshot).await;
    Ok(resolved.map_err(internal)?.agent_id)
}

async fn refuse_if_bot_turn(
    base: &Base,
    caller: Option<&CallerIdentity>,
    what: &str,
) -> OperationResult<()> {
    let Some(identity) = caller else {
        return Ok(());
    };
    if started_by_bot(base, &identity.run).await {
        return Err(OperationError::new(
            ErrorCode::Denied,
            format!("这一轮是别的 bot 的消息起的，不能{what}；需要的话在答复里说明，由用户来改"),
        ));
    }
    Ok(())
}

async fn started_by_bot(base: &Base, run: &RunId) -> bool {
    let Ok(core) = base.core() else {
        return false;
    };
    let Some(first) = legacy_ids::submission_of(run) else {
        return false;
    };
    let entry = match core.storage.submission(first).await {
        Ok(Some(record)) => match record.kind {
            SubmissionKind::Input {
                state: InputState::Placed { entry } | InputState::Done { entry, .. },
            } => entry,
            _ => return false,
        },
        _ => return false,
    };
    match core.storage.entry(entry).await {
        Ok(Some(stored)) => {
            stored.entry.kind == BOT_MESSAGE_ENTRY || stored.entry.kind == BOT_REPLY_ENTRY
        }
        _ => false,
    }
}

/// 改 automation 要有用户原话作证据（同事项的承诺类动词）：终端里（没有调用方）不要。
async fn require_evidence(
    base: &Base,
    caller: Option<&CallerIdentity>,
    verb: &str,
) -> OperationResult<()> {
    let what = if verb.ends_with("remove") {
        "删 automation"
    } else {
        "建 automation"
    };
    refuse_if_bot_turn(base, caller, what).await?;
    let (session, run) = match caller {
        Some(identity) => (Some(identity.session.clone()), Some(identity.run.clone())),
        None => (None, None),
    };
    let background_task = match &session {
        Some(session) => item_gate(base, session).await?,
        None => false,
    };
    let caller = ItemCaller::new(session, run, background_task).map_err(item_failure)?;
    base.items
        .commitment_evidence(&caller, verb)
        .await
        .map_err(item_failure)?;
    Ok(())
}

async fn item_gate(base: &Base, session: &SessionId) -> OperationResult<bool> {
    let core = base.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = base.snapshot();
    let resolved = agent_env::resolve(base, &*core.storage, record.current_branch, &snapshot)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    let mode = match resolved.profile.memory {
        MemoryMode::Shared => return Ok(record.kind == SessionKind::Task),
        MemoryMode::Private => "private",
        MemoryMode::Off => "off",
    };
    Err(OperationError::new(
        ErrorCode::Denied,
        format!(
            "这个会话的 Agent（{}）是 memory = {mode}：目标与领域属于操作者本人，给别人用的 Agent \
             看不到也改不了",
            resolved.agent_id
        ),
    ))
}

fn item_failure(error: ItemFailure) -> OperationError {
    match error {
        ItemFailure::Rule(error @ ItemError::NotAllowed { .. }) => {
            OperationError::new(ErrorCode::Conflict, error.to_string())
        }
        ItemFailure::Rule(error) => OperationError::invalid(error.to_string()),
        ItemFailure::Invalid(message) => OperationError::invalid(message),
        ItemFailure::Repo(error) => error.into(),
        ItemFailure::Ledger(message) => OperationError::new(ErrorCode::Internal, message),
    }
}

async fn remember_receipt(
    base: &Base,
    caller: Option<&CallerIdentity>,
    request_key: &str,
    kind: RunReceiptKind,
    target: &str,
    title: &str,
    detail: &str,
) {
    let Some(caller) = caller else { return };
    let kind = match kind {
        RunReceiptKind::Worker => "worker",
        RunReceiptKind::Automation => "automation",
    };
    let receipt = NewRunReceipt {
        request_key: request_key.to_owned(),
        session: caller.session.as_str().to_owned(),
        run: caller.run.as_str().to_owned(),
        kind: kind.to_owned(),
        target: target.to_owned(),
        title: title.to_owned(),
        detail: detail.to_owned(),
    };
    if let Err(error) = TursoRunReceiptRepo::new(base.db.clone())
        .add(receipt, base.clock.now())
        .await
    {
        tracing::warn!(%error, kind, "回执没记上");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandboxed_bot_cannot_hand_a_precheck_to_the_default_bot() {
        assert!(leaves_sandbox("b", SandboxMode::ReadOnly, "a"));
        assert!(leaves_sandbox("b", SandboxMode::WorkspaceWrite, "a"));
        assert!(!leaves_sandbox("b", SandboxMode::Full, "a"));
        // 默认 bot 自己登记的，预检就在它自己的沙箱里跑。
        assert!(!leaves_sandbox("a", SandboxMode::ReadOnly, "a"));
    }

    #[test]
    fn every_becomes_a_five_field_expression_or_says_to_use_cron() {
        assert_eq!(every_to_cron("10m", false).unwrap(), "*/10 * * * *");
        assert_eq!(every_to_cron("30m", false).unwrap(), "*/30 * * * *");
        assert_eq!(every_to_cron("1h", false).unwrap(), "0 * * * *");
        assert_eq!(every_to_cron("6h", false).unwrap(), "0 */6 * * *");
        assert_eq!(every_to_cron("1d", false).unwrap(), "0 0 * * *");
        assert!(every_to_cron("5m", false).unwrap_err().contains("10 分钟"));
        assert!(every_to_cron("45m", false).unwrap_err().contains("--cron"));
        assert!(every_to_cron("5h", false).unwrap_err().contains("--cron"));
        assert!(every_to_cron("2d", false).unwrap_err().contains("--cron"));
        assert!(every_to_cron("soon", false).unwrap_err().contains("--cron"));
    }

    #[test]
    fn a_precheck_allows_every_down_to_one_minute() {
        assert_eq!(every_to_cron("1m", true).unwrap(), "*/1 * * * *");
        assert_eq!(every_to_cron("5m", true).unwrap(), "*/5 * * * *");
        assert!(every_to_cron("0m", true).is_err());
        assert!(every_to_cron("7m", true).unwrap_err().contains("--cron"));
        assert!(!every_to_cron("1m", false).unwrap_err().contains("monitor"));
    }

    #[test]
    fn until_takes_a_duration_or_a_future_instant() {
        let now: jiff::Timestamp = "2026-12-17T00:00:00Z".parse().unwrap();
        assert_eq!(
            parse_until("2h", now).unwrap(),
            "2026-12-17T02:00:00Z".parse().unwrap()
        );
        assert_eq!(
            parse_until("1d", now).unwrap(),
            "2026-12-18T00:00:00Z".parse().unwrap()
        );
        assert!(parse_until("2026-12-17T08:00:00+08:00", now).is_err());
        assert!(parse_until("2026-12-18T08:00:00+08:00", now).is_ok());
        assert!(parse_until("later", now).is_err());
    }
}

//! `komo automation …`（`docs/lean.md` §2.2）：一次性（`--after|--at`）与重复（`--every|--cron`）合成一个命令。
//!
//! - **一次性**是定时唤醒（runtime 的 `komo.wakes` / `komo.wake` 任务、到点放 `wake.fire`）：只能在 Run 里登记，
//!   要叫醒的就是那个会话。
//! - **重复**接 Cron 调度器，存在独立的 `automations` 表里（`komo-store` 的 `TursoAutomationRepo`），`--item` 只是
//!   可选的关联：关联着事项就跟着它的状态走（搁置、结案、不再管的事项，定时不响），不关联的永远追踪。
//!   一个事项可以有不止一个 automation。原来挂在事项行上的定时启动时搬进了这张表（`id` 沿用事项 id）。
//!   设置 / 去掉要有"用户原话"（同 `goal.schedule`：Run 里找不到用户说的话、后台任务会话被拒）。
//!
//! 内置项（每个开着的 Agent 一份 Tidy-up，`docs/lean.md` §7.9）也列在清单里，id 是 `tidy-up:<agent>`：`show` 看、
//! `run` 立即整理一次，开关用 `komo tidy-up set`。
//!
//! 清单把两种放在一起；`show` / `remove` / `run` / `runs` 先按一次性的短号找，找不到再按 Cron 的 id（或唯一前缀）。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::cron::{CronJob, Trigger};
use komo_kernel::protocol::http::{
    AreaMigrationResponse, AutomationCreateRequest, AutomationDetail, AutomationListQuery,
    AutomationListResponse, AutomationRun, AutomationRunsResponse, AutomationSummary, CommandReply,
    ScheduleSpec, TidyUpSetRequest,
};
use komo_kernel::types::handle::parse_handle;
use komo_kernel::types::ids::{CronJobId, ItemId, SessionId};
use komo_kernel::types::item::ItemKind;
use komo_runtime::durable::harness::orchestration::automation::{
    self, AutomationRecord, AutomationRequest, AutomationState, AutomationWhen,
};

use super::orchestrate::resolve_caller;
use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::service::durable::SessionError;
use crate::service::durable::background::tidy_up;
use crate::service::durable::sessions::time_of;
use crate::service::{item_ops, schedule};

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/automations", get(list).post(create))
        .route("/v1/tidy-up", post(tidy_up_set))
        .route("/v1/automations/area-migration", get(migrate_areas))
        .route("/v1/automations/{id}", get(show).delete(remove))
        .route("/v1/automations/{id}/run", post(run))
        .route("/v1/automations/{id}/runs", get(runs))
}

/// `--every 10m|1h|1d` 转成五字段表达式。五字段表达式表达不了的间隔（不能整除的分钟、跨天的小时）拒绝，
/// 报错说明改用 `--cron`。不短于 10 分钟；带 `--precheck` 的允许到 1 分钟（预检不通过不叫模型，成本低）。
fn every_to_cron(raw: &str, precheck: bool) -> Result<String, String> {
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
fn parse_until(raw: &str, now: jiff::Timestamp) -> Result<jiff::Timestamp, String> {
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

fn schedule_text(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Cron { expr, tz } => format!("{expr} {tz}"),
        Trigger::At { at } => format!("@at {at}"),
    }
}

fn cron_summary(job: &CronJob) -> AutomationSummary {
    AutomationSummary {
        id: job.id.to_string(),
        kind: "every".into(),
        title: job.name.clone(),
        schedule: schedule_text(&job.trigger),
        next: job.next_run_at,
        state: job.status.as_str().to_owned(),
        item: job.item.as_ref().map(ToString::to_string),
        session: None,
        builtin: crate::service::look_around::is_builtin_job(job.id.as_str()),
    }
}

pub(crate) async fn wake_summary(
    state: &crate::service::state::GatewayState,
    record: &AutomationRecord,
) -> ApiResult<AutomationSummary> {
    let core = state.core()?;
    let session = core
        .storage
        .conversation(record.conversation)
        .await
        .map_err(SessionError::from)?
        .and_then(|conversation| conversation.session)
        .map(SessionId::from_raw);
    let (state_name, next) = match record.state {
        AutomationState::Pending => ("pending", Some(time_of(record.due))),
        AutomationState::Fired { .. } => ("fired", None),
        AutomationState::Cancelled { .. } => ("cancelled", None),
    };
    let title = record
        .title
        .clone()
        .or_else(|| {
            record
                .note
                .lines()
                .next()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "一次性唤醒".into());
    Ok(AutomationSummary {
        id: record.handle(),
        kind: "once".into(),
        title,
        schedule: time_of(record.due).to_string(),
        next,
        state: state_name.into(),
        item: record.item.clone(),
        session,
        builtin: false,
    })
}

/// 全部 automation 的清单行：一次性的、重复的、内置的（Tidy-up）。`all` 带上已触发、已取消、已结束的。
/// 网页的 bot 活动面板按 Agent 筛它（`service::bots`）。
pub(crate) async fn summaries(
    state: &crate::service::state::GatewayState,
    all: bool,
) -> ApiResult<Vec<AutomationSummary>> {
    let core = state.core()?;
    let mut automations = Vec::new();
    for record in automation::list(&*core.storage)
        .await
        .map_err(SessionError::from)?
    {
        if all || record.is_pending() {
            automations.push(wake_summary(state, &record).await?);
        }
    }
    for job in state.cron.list().await.map_err(internal)? {
        if all || job.status != komo_kernel::cron::JobStatus::Done {
            automations.push(cron_summary(&job));
        }
    }
    automations.extend(tidy_up::listed(state).into_iter().map(tidy_summary));
    Ok(automations)
}

async fn list(
    State(api): State<Api>,
    Query(query): Query<AutomationListQuery>,
) -> ApiResult<Json<AutomationListResponse>> {
    Ok(Json(AutomationListResponse {
        automations: summaries(&api.state, query.all).await?,
    }))
}

fn tidy_summary(listed: tidy_up::Listed) -> AutomationSummary {
    AutomationSummary {
        id: format!("tidy-up:{}", listed.agent),
        kind: "built-in".into(),
        title: format!("整理 MEMORY.md（{}）", listed.name),
        schedule: "每天一次，Agent 空闲时".into(),
        next: listed
            .next_ms
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()),
        state: "active".into(),
        item: None,
        session: None,
        builtin: true,
    }
}

/// `komo tidy-up set --on|--off`：改 `[agents.<id>] tidy_up`，热重载生效。
async fn tidy_up_set(
    State(api): State<Api>,
    Json(request): Json<TidyUpSetRequest>,
) -> ApiResult<Json<CommandReply>> {
    let state = &api.state;
    crate::service::bot_messages::refuse_if_bot_turn(
        state,
        request.caller.as_ref(),
        "改整理的设置",
    )
    .await?;
    let snapshot = state.snapshot();
    let profile = match request
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(wanted) => snapshot
            .agent
            .resolve_ref(wanted)
            .map_err(|err| ApiFailure::invalid(err.to_string()))?
            .clone(),
        None => snapshot.agent.default_profile().clone(),
    };
    tidy_up::set_enabled(state, &profile.id, request.enabled)
        .await
        .map_err(ApiFailure::invalid)?;
    Ok(Json(CommandReply {
        handle: None,
        text: if request.enabled {
            format!("已开启 {} 的 Tidy-up", profile.name)
        } else {
            format!("已关闭 {} 的 Tidy-up", profile.name)
        },
    }))
}

fn internal(error: impl std::fmt::Display) -> ApiFailure {
    ApiFailure::new(
        komo_kernel::protocol::http::ErrorCode::Internal,
        error.to_string(),
    )
}

enum Found {
    Wake(AutomationRecord),
    Cron(CronJob),
    /// 内置的 Tidy-up，值是 Agent 名。
    TidyUp(String),
}

async fn find(api: &Api, raw: &str) -> ApiResult<Found> {
    let state = &api.state;
    let core = state.core()?;
    let wanted = raw.trim().trim_start_matches('#');
    if let Some(agent_ref) = wanted.strip_prefix("tidy-up:") {
        let profile = state
            .snapshot()
            .agent
            .resolve_ref(agent_ref)
            .map_err(|err| ApiFailure::not_found(err.to_string()))?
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
    let jobs = state.cron.list().await.map_err(internal)?;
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
    Err(ApiFailure::not_found(format!(
        "automation #{wanted}（`komo automation list` 看现有的）"
    )))
}

async fn create(
    State(api): State<Api>,
    Json(request): Json<AutomationCreateRequest>,
) -> ApiResult<Json<CommandReply>> {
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
        return Err(ApiFailure::invalid(
            "时间要给一个：一次性用 --after 20m 或 --at <RFC3339 时刻>，重复用 --every 1h 或 --cron \"<表达式>\"",
        ));
    }
    if request.after_secs.is_some() || request.at.is_some() {
        if request.precheck.is_some() {
            return Err(ApiFailure::invalid(
                "--precheck 只用在重复的 automation 上（--every / --cron）：一次性的到点就该叫醒你",
            ));
        }
        if request.once || request.until.is_some() {
            return Err(ApiFailure::invalid(
                "--once / --until 只用在重复的 automation 上（--every / --cron + --precheck）",
            ));
        }
        return create_once(&api, request).await.map(Json);
    }
    if request.once
        && request
            .precheck
            .as_deref()
            .is_none_or(|c| c.trim().is_empty())
    {
        return Err(ApiFailure::invalid(
            "--once 要配 --precheck：预检第一次通过就触发一次，没有条件就是 --after / --at",
        ));
    }
    create_recurring(&api, request).await.map(Json)
}

async fn create_once(api: &Api, request: AutomationCreateRequest) -> ApiResult<CommandReply> {
    let state = &api.state;
    let core = state.core()?;
    let Some(identity) = &request.caller else {
        return Err(ApiFailure::invalid(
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
                ApiFailure::invalid(format!(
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
            &caller.who,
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
        return Err(ApiFailure::new(
            komo_kernel::protocol::http::ErrorCode::Denied,
            reply.text,
        ));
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
        crate::service::background_runs::remember(
            state,
            Some(identity),
            request.request_key.as_str(),
            komo_kernel::protocol::background::RunReceiptKind::Automation,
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

/// 改 automation 要有用户原话作证据（同事项的承诺类动词）：终端里（没有调用方）不要。
async fn require_evidence(
    state: &std::sync::Arc<crate::service::state::GatewayState>,
    caller: Option<&komo_kernel::protocol::http::CallerIdentity>,
    verb: &str,
) -> ApiResult<()> {
    let what = if verb.ends_with("remove") {
        "删 automation"
    } else {
        "建 automation"
    };
    crate::service::bot_messages::refuse_if_bot_turn(state, caller, what).await?;
    let (session, run) = match caller {
        Some(identity) => (Some(identity.session.clone()), Some(identity.run.clone())),
        None => (None, None),
    };
    let caller = item_ops::caller(state, &session, &run).await?;
    state
        .items
        .commitment_evidence(&caller, verb)
        .await
        .map_err(|error| ApiFailure::from(item_ops::failure(error)))?;
    Ok(())
}

/// 预检命令在默认 bot 的环境里原样执行，不经模型。登记它的是另一个受限沙箱里的 bot 时拒绝：
/// 否则它借一条预检就能跑出自己的沙箱。
async fn precheck_stays_in_sandbox(
    state: &crate::service::state::GatewayState,
    caller: Option<&komo_kernel::protocol::http::CallerIdentity>,
) -> ApiResult<()> {
    let Some(identity) = caller else {
        return Ok(());
    };
    let agent = state
        .core()?
        .storage
        .session(identity.session.as_str())
        .await
        .map_err(internal)?
        .and_then(|session| session.agent);
    let snapshot = state.snapshot();
    let profile = agent.as_deref().and_then(|id| snapshot.agent.get(id));
    match profile {
        Some(profile)
            if leaves_sandbox(&profile.id, profile.sandbox, &snapshot.agent.default_bot) =>
        {
            Err(ApiFailure::new(
                komo_kernel::protocol::http::ErrorCode::Denied,
                format!(
                    "{} 在受限沙箱里，不能登记 --precheck：预检命令由默认 bot 在沙箱外执行。去掉它，\
                     或请用户在终端里登记",
                    profile.name
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// `bot` 登记的预检由 `default_bot` 执行，会不会因此跑出它自己的沙箱。
fn leaves_sandbox(
    bot: &str,
    sandbox: komo_kernel::types::agent::SandboxMode,
    default_bot: &str,
) -> bool {
    bot != default_bot && sandbox != komo_kernel::types::agent::SandboxMode::Full
}

async fn create_recurring(api: &Api, request: AutomationCreateRequest) -> ApiResult<CommandReply> {
    let state = &api.state;
    let hash = komo_kernel::types::digest::ContentHash::of_json(&request).map_err(internal)?;
    if let Some(previous) = api
        .idempotency
        .lookup_operation::<CommandReply>(Some(&request.request_key), &hash)?
    {
        return Ok(previous);
    }
    let schedule = match (&request.every, &request.cron) {
        (Some(every), _) => every_to_cron(
            every,
            request
                .precheck
                .as_deref()
                .is_some_and(|command| !command.trim().is_empty()),
        )
        .map_err(ApiFailure::invalid)?,
        (None, Some(cron)) if cron.trim_start().starts_with("@at") => {
            return Err(ApiFailure::invalid(
                "--cron 写五字段表达式；只响一次的用 --at <时刻>",
            ));
        }
        (None, Some(cron)) => cron.trim().to_owned(),
        (None, None) => unreachable!("调用方已经核对过恰好给了一个"),
    };
    if request.prompt.trim().is_empty() {
        return Err(ApiFailure::invalid(
            "重复的 automation 要写每次触发做什么：提示词从 --note 或 stdin 给",
        ));
    }
    let item = request.item.as_deref().map(ItemId::from_raw);
    if let Some(item) = &item {
        state
            .items
            .get(item)
            .await
            .map_err(|error| ApiFailure::from(item_ops::failure(error)))?;
    }
    require_evidence(state, request.caller.as_ref(), "automation.create").await?;
    let precheck = request
        .precheck
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty());
    if precheck.is_some() {
        precheck_stays_in_sandbox(state, request.caller.as_ref()).await?;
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
        .map(|raw| parse_until(raw, state.clock.now()))
        .transpose()
        .map_err(ApiFailure::invalid)?;
    let id =
        CronJobId::from_raw(komo_kernel::types::ids::uuid_v7_at(state.clock.now()).to_string());
    let job = schedule::build_job(
        state,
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
    let mut job = job;
    if request.once || until.is_some() {
        job.once = request.once;
        job.until = until;
        // 条件等待叫醒的是登记它的会话；终端里登记（没有调用方）就退回普通 Cron 的投递。
        if request.once
            && let Some(identity) = &request.caller
        {
            let caller = resolve_caller(state.core()?, identity).await?;
            job.wake = Some(caller.who.conversation);
        }
        // 截止与一次触发会改下一个槽位：重算。
        let zones = komo_runtime::scheduler::JiffZoneResolver::new();
        job.advance(state.clock.now(), &zones)
            .map_err(|error| ApiFailure::invalid(error.to_string()))?;
    }
    let job = schedule::store_job(state, job, true).await?;
    let summary = cron_summary(&job);
    let reply = CommandReply {
        text: format!(
            "已登记 #{}「{}」（{}）",
            summary.id, job.name, summary.schedule
        ),
        handle: Some(summary.id.clone()),
    };
    api.idempotency
        .remember(Some(&request.request_key), &hash, &reply);
    // 这一轮回复下面出一行「建了定时：…」（`docs/redesign-product.md` §4.2）。
    crate::service::background_runs::remember(
        state,
        request.caller.as_ref(),
        request.request_key.as_str(),
        komo_kernel::protocol::background::RunReceiptKind::Automation,
        &summary.id,
        &job.name,
        &summary.schedule,
    )
    .await;
    Ok(reply)
}

async fn show(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<AutomationDetail>> {
    Ok(Json(match find(&api, &id).await? {
        Found::Wake(record) => {
            let origin = format!(
                "登记于 Run {}：{}",
                record.origin.run, record.origin.command
            );
            AutomationDetail {
                summary: wake_summary(&api.state, &record).await?,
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
            let listed = tidy_up::listed(&api.state)
                .into_iter()
                .find(|listed| listed.agent == agent)
                .unwrap_or(tidy_up::Listed {
                    name: api
                        .state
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
                prompt: "内置：每天一次，Agent 空闲时整理 MEMORY.md（合并重复、退休过期、细节挪到主题文件），\
                         被移走的进 memory/archive.md；komo tidy-up set --off 关掉。"
                    .into(),
                precheck: None,
                origin: None,
                trigger_once: false,
                until: None,
            }
        }
    }))
}

async fn remove(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(act): Query<ActQuery>,
) -> ApiResult<Json<CommandReply>> {
    let state = &api.state;
    let core = state.core()?;
    let found = find(&api, &id).await?;
    let (session, run) = identity_of(&act);
    match found {
        Found::Wake(record) => {
            let scope = match &act.session {
                Some(session) => Some(core.session(session.as_str()).await?.current_branch),
                None => None,
            };
            let reply = core
                .harness
                .automation_cancel(&core.engine, scope, &record.handle())
                .await
                .map_err(SessionError::from)?;
            if reply.is_error {
                return Err(ApiFailure::new(
                    komo_kernel::protocol::http::ErrorCode::Denied,
                    reply.text,
                ));
            }
            Ok(Json(CommandReply {
                handle: Some(record.handle()),
                text: reply.text,
            }))
        }
        Found::TidyUp(agent) => Err(ApiFailure::invalid(format!(
            "这是内置项，不能删：komo tidy-up set --agent {agent} --off 关掉它"
        ))),
        Found::Cron(job) => {
            if crate::service::look_around::is_builtin_job(job.id.as_str()) {
                return Err(ApiFailure::new(
                    komo_kernel::protocol::http::ErrorCode::Denied,
                    "内置 automation 不能删：停用主动看看用 `komo look-around set --off`",
                ));
            }
            let caller = session.clone().zip(run.clone()).map(|(session, run)| {
                komo_kernel::protocol::http::CallerIdentity {
                    session,
                    run,
                    call: None,
                }
            });
            require_evidence(state, caller.as_ref(), "automation.remove").await?;
            state.cron.remove(&job.id).await.map_err(internal)?;
            Ok(Json(CommandReply {
                handle: Some(job.id.to_string()),
                text: format!("已去掉 #{}「{}」", job.id, job.name),
            }))
        }
    }
}

/// `DELETE` / `POST …/run` 的调用方：在 Run 里的命令带自己的会话与 Run（query 里）。
#[derive(serde::Deserialize, Default)]
struct ActQuery {
    session: Option<SessionId>,
    run: Option<komo_kernel::types::ids::RunId>,
}

fn identity_of(act: &ActQuery) -> (Option<SessionId>, Option<komo_kernel::types::ids::RunId>) {
    (act.session.clone(), act.run.clone())
}

async fn run(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<CommandReply>> {
    let job = match find(&api, &id).await? {
        Found::Cron(job) => job,
        Found::TidyUp(agent) => {
            let text = tidy_up::run_once(&api.state, &agent, true)
                .await
                .map_err(ApiFailure::invalid)?;
            return Ok(Json(CommandReply {
                handle: Some(format!("tidy-up:{agent}")),
                text,
            }));
        }
        Found::Wake(_) => {
            return Err(ApiFailure::invalid(
                "一次性的 automation 不能 run：等它到点，或 komo automation remove 之后重建",
            ));
        }
    };
    let fired = schedule::run_now(&api.state, &job.id).await?;
    Ok(Json(CommandReply {
        handle: Some(job.id.to_string()),
        text: format!(
            "已触发 #{}：会话 {}（Run {}）",
            job.id, fired.session, fired.run
        ),
    }))
}

async fn runs(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<AutomationRunsResponse>> {
    let runs = match find(&api, &id).await? {
        Found::Wake(record) => match record.state {
            AutomationState::Fired { at } => vec![AutomationRun {
                at: time_of(at),
                status: "fired".into(),
                session: wake_summary(&api.state, &record).await?.session,
                run: None,
                error: None,
            }],
            _ => Vec::new(),
        },
        Found::TidyUp(_) => Vec::new(),
        Found::Cron(job) => api
            .state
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
    Ok(Json(AutomationRunsResponse { runs }))
}

/// 领域并进 automation 的一次性核对（只读）：有定时的领域已经是重复的 automation（定时存在它那一行），
/// 没有定时的列出来，转 Item 还是丢弃由用户定。
async fn migrate_areas(State(api): State<Api>) -> ApiResult<Json<AreaMigrationResponse>> {
    let state = &api.state;
    let areas = state
        .items
        .list(Some(ItemKind::Area), false)
        .await
        .map_err(|error| internal(error.to_string()))?;
    let mut response = AreaMigrationResponse::default();
    for area in areas {
        let jobs = state
            .cron
            .for_item(&ItemId::from_raw(area.id.as_str()))
            .await
            .map_err(internal)?;
        if jobs.is_empty() {
            response
                .unscheduled
                .push(format!("{}@{} {}", area.id, area.revision, area.title));
        } else {
            response.scheduled.extend(jobs.iter().map(cron_summary));
        }
    }
    Ok(Json(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandboxed_bot_cannot_hand_a_precheck_to_the_default_bot() {
        use komo_kernel::types::agent::SandboxMode;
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

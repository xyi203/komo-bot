//! 目标和领域操作，由 HTTP 与内置工具共用。

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::Date;
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::http::{
    ClosureConvention, ErrorCode, ManualCronRunResponse, MatterActionRequest, MatterAddRequest,
    MatterClosure, MatterDetail, MatterListQuery, MatterListResponse,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::ids::{CronJobId, MatterId, SessionId};
use komo_kernel::types::matter::{Matter, MatterError, MatterVerb};
use komo_memory::matter::{Caller, MatterFailure};

use super::durable::hooks;
use super::error::{OperationError, OperationResult};
use super::idempotency::{Idempotency, body_hash};
use super::schedule;
use super::state::GatewayState;

pub(crate) async fn list(
    state: &GatewayState,
    query: MatterListQuery,
) -> OperationResult<MatterListResponse> {
    if let Some(session) = &query.session {
        gate(state, session).await?;
    }
    let matters = state
        .matters
        .list(query.kind, query.all)
        .await
        .map_err(failure)?;
    let schedules = schedule::schedules_of(state, &matters).await?;
    // 在等你的目标（P16）：读不出来不拖垮列表，只是这一回不标。
    let waiting = match state.core()?.waiting_by_goal(&matters).await {
        Ok(waiting) => waiting.into_iter().collect(),
        Err(error) => {
            tracing::warn!(%error, "目标列表的「在等你」没算出来");
            Default::default()
        }
    };
    Ok(MatterListResponse {
        matters,
        schedules,
        waiting,
        today: today(state),
    })
}

/// 一条事项的详情：目标本身加它的定时（`fired` 只有 `run` 动词带）。
pub(crate) async fn detail_of(
    state: &GatewayState,
    matter: Matter,
    fired: Option<ManualCronRunResponse>,
) -> OperationResult<MatterDetail> {
    let schedule = schedule::schedule_of(state, &matter.id).await?;
    Ok(MatterDetail {
        matter,
        schedule,
        fired,
        overview: None,
        today: today(state),
        still_linked: Vec::new(),
        closure: None,
    })
}

pub(crate) async fn add(
    state: &GatewayState,
    idempotency: &Idempotency,
    request: MatterAddRequest,
) -> OperationResult<MatterDetail> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<MatterDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(state, &request.session, &request.run).await?;
    // 定时先校验（时区、表达式、effort、工作目录……），过了再建目标：不留一个建了一半的目标。
    let job = match &request.schedule {
        Some(spec) => {
            let title = request.title.trim();
            Some(schedule::build_job(
                state,
                CronJobId::from_raw("pending"),
                None,
                title,
                request.description.as_deref(),
                None,
                spec,
            )?)
        }
        None => None,
    };
    let matter = state
        .matters
        .add(&request, &caller)
        .await
        .map_err(failure)?;
    if let Some(mut job) = job {
        job.id = CronJobId::from_raw(matter.id.as_str());
        job.item = Some(matter.id.clone());
        job.name = matter.title.clone();
        state.cron.put(job).await?;
    }
    let detail = detail_of(state, matter, None).await?;
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

pub(crate) async fn act(
    state: &Arc<GatewayState>,
    idempotency: &Idempotency,
    id: MatterId,
    verb: MatterVerb,
    request: MatterActionRequest,
) -> OperationResult<MatterDetail> {
    // 键管的是"同一次操作重试"：同一个键换了事项或动词，就不是同一次。
    let hash = body_hash(&(&id, verb, &request));
    if let Some(previous) =
        idempotency.lookup_operation::<MatterDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(state, &request.session, &request.run).await?;
    if verb.is_schedule() {
        let detail = act_on_schedule(state, &id, verb, &request, &caller).await?;
        idempotency.remember(request.request_key.as_ref(), &hash, &detail);
        return Ok(detail);
    }
    let matter = state
        .matters
        .apply(&id, verb, &request, &caller)
        .await
        .map_err(failure)?;
    // 结案时提醒还挂着的触发器：不自动删，触发器可能另有用途（§8）。
    let still_linked = if matches!(
        verb,
        MatterVerb::Done | MatterVerb::Drop | MatterVerb::Retire
    ) {
        matter.triggers.clone()
    } else {
        Vec::new()
    };
    let closure = settle_memories(state, &matter, verb).await?;
    let detail = MatterDetail {
        still_linked,
        closure,
        ..detail_of(state, matter, None).await?
    };
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// `schedule` / `unschedule` / `run`：定时是目标上的另一块，不经状态机、不升目标的版本。
///
/// 设置与去掉改的是用户要它什么时候做什么，是承诺类操作（Run 里要有用户原话，任务会话与定时会话被拒，
/// 同 `goal.add`）；`run` 是推进，不要原话。定时只给还在追踪（未结案）的目标设、触发；去掉随时可以。
async fn act_on_schedule(
    state: &Arc<GatewayState>,
    id: &MatterId,
    verb: MatterVerb,
    request: &MatterActionRequest,
    caller: &Caller,
) -> OperationResult<MatterDetail> {
    let matter = state.matters.get(id).await.map_err(failure)?;
    if let Some(kind) = request.kind
        && kind != matter.kind
    {
        return Err(OperationError::invalid(format!(
            "{id} 是{}，不是{}：用 `komo {}`",
            matter.kind.label(),
            kind.label(),
            matter.kind
        )));
    }
    if let Some(expected) = request.expected_revision
        && expected != matter.revision
    {
        return Err(komo_kernel::traits::RepoError::VersionConflict {
            expected,
            actual: matter.revision,
        }
        .into());
    }
    // 只有 schedule 认 `schedule` 字段；别的动词带了别的字段报错，同其余动词。
    if verb != MatterVerb::Schedule && request.schedule.is_some() {
        return Err(OperationError::invalid(format!(
            "{verb} 不认 `schedule` 这个字段"
        )));
    }
    let other_fields = request.title.is_some()
        || request.next.is_some()
        || request.waiting_for.is_some()
        || request.due.is_some()
        || request.clear_due
        || request.standard.is_some()
        || request.description.is_some()
        || request.trigger.is_some();
    if other_fields {
        return Err(OperationError::invalid(format!(
            "{verb} 只认定时的字段，不改目标的内容：改内容用 edit"
        )));
    }
    if verb.is_commitment() {
        state
            .matters
            .commitment_evidence(caller, verb.as_str())
            .await
            .map_err(failure)?;
    }
    if verb != MatterVerb::Unschedule && matter.state.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "{} {id} 已经是 {}，不再追踪：定时不给结案的{}设置或触发（先 reopen）",
                matter.kind.label(),
                matter.state,
                matter.kind.label()
            ),
        ));
    }

    let job_id = CronJobId::from_raw(id.as_str());
    match verb {
        MatterVerb::Schedule => {
            let spec = request.schedule.as_ref().ok_or_else(|| {
                OperationError::invalid("schedule 要给定时的字段（schedule、timezone、prompt …）")
            })?;
            let existing = state.cron.get(&job_id).await?;
            let definition_changed = existing.is_none() || schedule::changes_definition(spec);
            let job = schedule::build_job(
                state,
                job_id.clone(),
                Some(id.clone()),
                &matter.title,
                matter.description.as_deref(),
                existing,
                spec,
            )?;
            schedule::store_job(state, job, definition_changed).await?;
            detail_of(state, matter, None).await
        }
        MatterVerb::Unschedule => {
            if !state.cron.remove(&job_id).await? {
                return Err(OperationError::invalid(format!(
                    "{} {id} 没有定时",
                    matter.kind.label()
                )));
            }
            detail_of(state, matter, None).await
        }
        MatterVerb::Run => {
            let fired = schedule::run_now(state, &job_id).await?;
            detail_of(state, matter, Some(fired)).await
        }
        _ => unreachable!("is_schedule 只有这三个"),
    }
}

/// 结案归档 / 重开恢复（`memory.md` §9.6「结案归档」）：事项写完之后，按事项**现在**的状态
/// 把它名下的记忆理一遍。看状态而不看这次动词，所以对已在目标状态上的重复请求（上一次
/// 事项写完、归档没跑完）也会补上；归档本身幂等。结案与归档不在同一个 aux.db 事务里（事项与
/// 记忆是两个仓储），差别见 `komo_memory::belongs` 的模块注释。
async fn settle_memories(
    state: &GatewayState,
    matter: &komo_kernel::types::matter::Matter,
    verb: MatterVerb,
) -> OperationResult<Option<MatterClosure>> {
    let memories = &state.memories;
    if matter.state.is_closed() {
        let outcome = memories
            .archive_for(&matter.id)
            .await
            .map_err(|error| OperationError::new(ErrorCode::Internal, error.to_string()))?;
        return Ok(Some(closure_of(outcome)));
    }
    if verb == MatterVerb::Reopen {
        let outcome = memories
            .restore_for(&matter.id)
            .await
            .map_err(|error| OperationError::new(ErrorCode::Internal, error.to_string()))?;
        if outcome.restored > 0 && memories.space().is_some() {
            // 改了 revision，旧版本的向量失效：补齐一次。
            if let Err(error) = memories.schedule_index() {
                tracing::warn!(%error, "重开之后补向量没提交上，先只靠关键词命中");
            }
        }
        return Ok(Some(closure_of(outcome)));
    }
    Ok(None)
}

fn closure_of(outcome: komo_memory::BelongsOutcome) -> MatterClosure {
    MatterClosure {
        archived: outcome.archived,
        restored: outcome.restored,
        conventions: outcome
            .conventions
            .into_iter()
            .map(|item| ClosureConvention {
                id: item.id,
                revision: item.revision,
                content: item.content,
                applies_when: item.applies_when,
            })
            .collect(),
    }
}

/// 带会话的写：先过闸，再看它是不是后台任务会话。
pub(crate) async fn caller(
    state: &GatewayState,
    session: &Option<SessionId>,
    run: &Option<komo_kernel::types::ids::RunId>,
) -> OperationResult<Caller> {
    let background_task = match session {
        Some(session) => gate(state, session).await?,
        None => false,
    };
    Caller::new(session.clone(), run.clone(), background_task).map_err(failure)
}

/// 给别人用的 Agent（`memory = private / off`）的会话拒掉（§2）；放行时答这个会话是不是
/// 后台任务。Profile 的判断与召回同一处（`hooks::resolve`）。
pub(crate) async fn gate(state: &GatewayState, session: &SessionId) -> OperationResult<bool> {
    let core = state.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = state.snapshot();
    let resolved = hooks::resolve(state, &*core.storage, record.current_branch, &snapshot)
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

pub(crate) fn failure(error: MatterFailure) -> OperationError {
    match error {
        // 起点不对：请求读得懂，是它与此刻的状态对不上。
        MatterFailure::Rule(error @ MatterError::NotAllowed { .. }) => {
            OperationError::new(ErrorCode::Conflict, error.to_string())
        }
        MatterFailure::Rule(error) => OperationError::invalid(error.to_string()),
        MatterFailure::Invalid(message) => OperationError::invalid(message),
        MatterFailure::Repo(error) => error.into(),
        MatterFailure::Ledger(message) => OperationError::new(ErrorCode::Internal, message),
    }
}

/// Gateway 本地时区的今天（§3「超期」）。时区走系统的（同 `komo cron` 的时刻显示）。
fn today(state: &GatewayState) -> Date {
    local_date(state.clock.now(), &jiff::tz::TimeZone::system())
}

fn local_date(now: Timestamp, zone: &jiff::tz::TimeZone) -> Date {
    now.to_zoned_datetime(zone.clone()).date()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC 的 10-31 16:30 在上海已经是 11-01：超期按 Gateway 本地的日期读。
    #[test]
    fn today_is_the_local_calendar_date() {
        let shanghai = jiff::tz::TimeZone::get("Asia/Shanghai").unwrap();
        assert_eq!(
            local_date(
                "2026-10-31T16:30:00Z".parse::<jiff::Timestamp>().unwrap(),
                &shanghai
            ),
            jiff::civil::date(2026, 11, 1)
        );
        assert_eq!(
            local_date(
                "2026-10-31T16:30:00Z".parse::<jiff::Timestamp>().unwrap(),
                &jiff::tz::TimeZone::UTC
            ),
            jiff::civil::date(2026, 10, 31)
        );
    }
}

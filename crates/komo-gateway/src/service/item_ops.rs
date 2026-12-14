//! 目标和领域操作，由 HTTP 与内置工具共用。

use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::Date;
use komo_items::{Caller, ItemFailure};
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::http::{
    ErrorCode, ItemActionRequest, ItemAddRequest, ItemDetail, ItemListQuery, ItemListResponse,
    ManualCronRunResponse,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::ids::{CronJobId, ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemError, ItemTrigger, ItemVerb};

use super::durable::hooks;
use super::error::{OperationError, OperationResult};
use super::idempotency::{Idempotency, body_hash};
use super::items;
use super::schedule;
use super::state::GatewayState;

pub(crate) async fn list(
    state: &GatewayState,
    query: ItemListQuery,
) -> OperationResult<ItemListResponse> {
    if let Some(session) = &query.session {
        gate(state, session).await?;
    }
    let items = state
        .items
        .list(query.kind, query.all)
        .await
        .map_err(failure)?;
    let schedules = schedule::schedules_of(state, &items).await?;
    // 在等你的目标（P16）：读不出来不拖垮列表，只是这一回不标。
    let waiting = match state.core()?.waiting_by_goal(&items).await {
        Ok(waiting) => waiting.into_iter().collect(),
        Err(error) => {
            tracing::warn!(%error, "目标列表的「在等你」没算出来");
            Default::default()
        }
    };
    let (status, asks) = items::statuses(state, &items).await?;
    Ok(ItemListResponse {
        items,
        schedules,
        waiting,
        status,
        asks,
        today: today(state),
    })
}

/// 一条事项的详情：目标本身加它的定时（`fired` 只有 `run` 动词带）。
pub(crate) async fn detail_of(
    state: &GatewayState,
    item: Item,
    fired: Option<ManualCronRunResponse>,
) -> OperationResult<ItemDetail> {
    let schedule = schedule::schedule_of(state, &item.id).await?;
    Ok(ItemDetail {
        item,
        schedule,
        fired,
        overview: None,
        status: None,
        today: today(state),
        still_linked: Vec::new(),
    })
}

pub(crate) async fn add(
    state: &GatewayState,
    idempotency: &Idempotency,
    request: ItemAddRequest,
) -> OperationResult<ItemDetail> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<ItemDetail>(request.request_key.as_ref(), &hash)?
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
    let item = state.items.add(&request, &caller).await.map_err(failure)?;
    if let Some(mut job) = job {
        job.id = CronJobId::from_raw(item.id.as_str());
        job.item = Some(item.id.clone());
        job.name = item.title.clone();
        state.cron.put(job).await?;
    }
    let detail = detail_of(state, item, None).await?;
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

pub(crate) async fn act(
    state: &Arc<GatewayState>,
    idempotency: &Idempotency,
    id: ItemId,
    verb: ItemVerb,
    request: ItemActionRequest,
) -> OperationResult<ItemDetail> {
    // 键管的是"同一次操作重试"：同一个键换了事项或动词，就不是同一次。
    let hash = body_hash(&(&id, verb, &request));
    if let Some(previous) =
        idempotency.lookup_operation::<ItemDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(state, &request.session, &request.run).await?;
    if verb.is_schedule() {
        let detail = act_on_schedule(state, &id, verb, &request, &caller).await?;
        idempotency.remember(request.request_key.as_ref(), &hash, &detail);
        return Ok(detail);
    }
    let core = state.core()?;
    if let (ItemVerb::Link, Some(ItemTrigger::Monitor { monitor, .. })) = (verb, &request.trigger) {
        items::check_monitor_link(core, monitor).await?;
    }
    // `wait` 要等的唤醒先对着登记核对一遍：本会话待触发的 automation、活着的 monitor 或未交回的 worker。
    let wake = match (verb, request.wake.as_deref()) {
        (ItemVerb::Wait, Some(raw)) => {
            let scope = match &caller {
                Caller::Run { session, .. } => {
                    Some(core.session(session.as_str()).await?.current_branch)
                }
                Caller::Operator => None,
            };
            Some(items::resolve_wake(state, scope, raw, &id).await?)
        }
        _ => None,
    };
    // 还有 worker 在为它跑：完成要确认（`item done --force`）。
    if verb == ItemVerb::Done && !request.force {
        let running = items::running_workers(core, &id).await?;
        if !running.is_empty() {
            let handles: Vec<String> = running.iter().map(|handle| format!("#{handle}")).collect();
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!(
                    "{id} 还有 worker {} 在跑，确定完成？加 --force",
                    handles.join("、")
                ),
            ));
        }
    }
    let item = state
        .items
        .apply_with_wake(&id, verb, &request, &caller, wake)
        .await
        .map_err(failure)?;
    if matches!(verb, ItemVerb::Done | ItemVerb::Drop) {
        journal_close(state, &caller, &item, verb).await;
    }
    // 结案时提醒还挂着的触发器：不自动删，触发器可能另有用途（§8）。
    let still_linked = if matches!(verb, ItemVerb::Done | ItemVerb::Drop | ItemVerb::Retire) {
        item.triggers.clone()
    } else {
        Vec::new()
    };
    let detail = ItemDetail {
        still_linked,
        ..detail_of(state, item, None).await?
    };
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// Item 结案（done / canceled）时在当月 journal 记一行（`docs/lean.md` §7.9）。记在动手的那个会话的
/// Agent 名下，终端里动手的记在默认 Agent 名下。写不进去只记日志：不挡结案。
async fn journal_close(state: &GatewayState, caller: &Caller, item: &Item, verb: ItemVerb) {
    let config = state.snapshot();
    let mut agent = config.agent.default_bot.clone();
    if let Caller::Run { session, .. } = caller
        && let Ok(core) = state.core()
        && let Ok(record) = core.session(session.as_str()).await
        && let Some(named) = record.agent
    {
        agent = named;
    }
    let outcome = if verb == ItemVerb::Done {
        "done"
    } else {
        "canceled"
    };
    let files = crate::bot_files::BotFiles::new(
        Arc::clone(&state.bot_docs),
        &agent,
        crate::bot_files::bot_dir_of(&config, &agent),
    );
    let date = super::durable::background::tidy_up::today(state);
    if let Err(error) = files.journal(date, &format!("{} {outcome} {}", item.id, item.title)) {
        tracing::warn!(%error, agent, item = %item.id, "Item 结案的 journal 没记下来");
    }
}

/// `schedule` / `unschedule` / `run`：定时是目标上的另一块，不经状态机、不升目标的版本。
///
/// 设置与去掉改的是用户要它什么时候做什么，是承诺类操作（Run 里要有用户原话，任务会话与定时会话被拒，
/// 同 `goal.add`）；`run` 是推进，不要原话。定时只给还在追踪（未结案）的目标设、触发；去掉随时可以。
async fn act_on_schedule(
    state: &Arc<GatewayState>,
    id: &ItemId,
    verb: ItemVerb,
    request: &ItemActionRequest,
    caller: &Caller,
) -> OperationResult<ItemDetail> {
    let item = state.items.get(id).await.map_err(failure)?;
    if let Some(kind) = request.kind
        && kind != item.kind
    {
        return Err(OperationError::invalid(format!(
            "{id} 是{}，不是{}：用 `komo {}`",
            item.kind.label(),
            kind.label(),
            item.kind
        )));
    }
    if let Some(expected) = request.expected_revision
        && expected != item.revision
    {
        return Err(komo_kernel::traits::RepoError::VersionConflict {
            expected,
            actual: item.revision,
        }
        .into());
    }
    // 只有 schedule 认 `schedule` 字段；别的动词带了别的字段报错，同其余动词。
    if verb != ItemVerb::Schedule && request.schedule.is_some() {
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
        || request.trigger.is_some()
        || request.checked.is_some();
    if other_fields {
        return Err(OperationError::invalid(format!(
            "{verb} 只认定时的字段，不改目标的内容：改内容用 edit"
        )));
    }
    if verb.is_commitment() {
        state
            .items
            .commitment_evidence(caller, verb.as_str())
            .await
            .map_err(failure)?;
    }
    if verb != ItemVerb::Unschedule && item.state.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "{} {id} 已经是 {}，不再追踪：定时不给结案的{}设置或触发（先 reopen）",
                item.kind.label(),
                item.state,
                item.kind.label()
            ),
        ));
    }

    // 事项的定时是 automations 里关联到它的那一个：`automation create --item` 建的也算。
    let existing = schedule::job_of(state, id).await?;
    let job_id = existing
        .as_ref()
        .map_or_else(|| CronJobId::from_raw(id.as_str()), |job| job.id.clone());
    match verb {
        ItemVerb::Schedule => {
            let spec = request.schedule.as_ref().ok_or_else(|| {
                OperationError::invalid("schedule 要给定时的字段（schedule、timezone、prompt …）")
            })?;
            let definition_changed = existing.is_none() || schedule::changes_definition(spec);
            let job = schedule::build_job(
                state,
                job_id.clone(),
                Some(id.clone()),
                &item.title,
                item.description.as_deref(),
                existing,
                spec,
            )?;
            schedule::store_job(state, job, definition_changed).await?;
            detail_of(state, item, None).await
        }
        ItemVerb::Unschedule => {
            if !state.cron.remove(&job_id).await? {
                return Err(OperationError::invalid(format!(
                    "{} {id} 没有定时",
                    item.kind.label()
                )));
            }
            detail_of(state, item, None).await
        }
        ItemVerb::Run => {
            let fired = schedule::run_now(state, &job_id).await?;
            detail_of(state, item, Some(fired)).await
        }
        _ => unreachable!("is_schedule 只有这三个"),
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

pub(crate) fn failure(error: ItemFailure) -> OperationError {
    match error {
        // 起点不对：请求读得懂，是它与此刻的状态对不上。
        ItemFailure::Rule(error @ ItemError::NotAllowed { .. }) => {
            OperationError::new(ErrorCode::Conflict, error.to_string())
        }
        ItemFailure::Rule(error) => OperationError::invalid(error.to_string()),
        ItemFailure::Invalid(message) => OperationError::invalid(message),
        ItemFailure::Repo(error) => error.into(),
        ItemFailure::Ledger(message) => OperationError::new(ErrorCode::Internal, message),
    }
}

/// 用户时区的今天（§3「超期」；`[owner] timezone`，没写是系统时区）。
fn today(state: &GatewayState) -> Date {
    local_date(
        state.clock.now(),
        &crate::service::owner_time::owner_zone(&state.snapshot()),
    )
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

    /// Item 关闭（done / canceled）自动在当月 journal 记一行；记在默认 Agent 名下（终端里动手）。
    #[tokio::test]
    async fn closing_an_item_appends_a_line_to_the_journal() {
        use crate::service::test_support::harness::FakeLlm;
        use crate::service::test_support::{TestGateway, config_toml};
        use komo_kernel::protocol::item::{ItemActionRequest, ItemAddRequest};
        use komo_kernel::types::item::ItemKind;

        let gateway = TestGateway::with(&config_toml(""), FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let idempotency = Idempotency::new();
        let add = |title: &str| ItemAddRequest {
            kind: ItemKind::Goal,
            title: title.into(),
            next: Some("开始".into()),
            due: None,
            standard: None,
            description: None,
            schedule: None,
            session: None,
            run: None,
            request_key: None,
            done_means: Some("做完".into()),
        };
        let shipped = state
            .items
            .add(&add("盯 owl 发布"), &Caller::Operator)
            .await
            .unwrap();
        let dropped = state
            .items
            .add(&add("换域名"), &Caller::Operator)
            .await
            .unwrap();

        act(
            state,
            &idempotency,
            shipped.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        act(
            state,
            &idempotency,
            dropped.id.clone(),
            ItemVerb::Drop,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();

        let assistant = state
            .snapshot()
            .agent
            .resolve_ref("assistant")
            .unwrap()
            .id
            .clone();
        let files = state.bot_files(&assistant);
        let journal = std::fs::read_to_string(
            files.journal_path(super::super::durable::background::tidy_up::today(state)),
        )
        .unwrap();
        assert!(
            journal.contains(&format!("{} done 盯 owl 发布", shipped.id)),
            "{journal}"
        );
        assert!(
            journal.contains(&format!("{} canceled 换域名", dropped.id)),
            "{journal}"
        );
        assert_eq!(journal.lines().count(), 2);
    }
}

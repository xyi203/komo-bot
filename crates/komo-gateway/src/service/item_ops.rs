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
    let (status, asks) =
        items::statuses(state, &items, &items::ActivityData::load(state).await?).await?;
    let waiting = status
        .iter()
        .filter_map(|(id, s)| s.intervention.as_ref().map(|w| (id.clone(), w.clone())))
        .collect();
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
    let item = if verb == ItemVerb::Wait {
        super::item_wait::act_wait(state, core, &id, &request, &caller).await?
    } else {
        state
            .items
            .apply(&id, verb, &request, &caller)
            .await
            .map_err(failure)?
    };
    if matches!(verb, ItemVerb::Done | ItemVerb::Drop) {
        journal_close(state, &caller, &item, verb).await;
        settle_blocked_workers(state, &caller, &item, verb).await;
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

/// 结案（done / drop）时收尾名下「等你」的 worker：受阻交回后在等派它的会话回话的，事项都结了就不会
/// 再有人回，留着只会让事项一直挂在「追踪中」。对每个走一遍 `komo worker stop` 的同一条路
/// （[`DurableCore::stop_task`]：标成已停、撤回排着的输入、停名下监听与定时，之后晚到的事件不再起
/// 轮次），worker 清单里就是「已交回」（结局「没有完成」），不另造状态；再在事项时间线记一条备注，
/// 写明收尾了哪个 worker，不悄悄改。
///
/// 不动的：在跑的（`done` 要 `--force` 那一类）、有待处理介入的（见 [`items::blocked_workers`]）、
/// 还带着别的未结案事项的（它的受阻对那个事项还有用）。失败只记日志：事项已经结了，不挡结案。
///
/// [`DurableCore::stop_task`]: super::durable::DurableCore::stop_task
async fn settle_blocked_workers(
    state: &GatewayState,
    caller: &Caller,
    item: &Item,
    verb: ItemVerb,
) {
    if let Err(error) = try_settle_blocked_workers(state, caller, item, verb).await {
        tracing::warn!(?error, item = %item.id, "结案时收尾「等你」的 worker 没做完");
    }
}

async fn try_settle_blocked_workers(
    state: &GatewayState,
    caller: &Caller,
    item: &Item,
    verb: ItemVerb,
) -> OperationResult<()> {
    let core = state.core()?;
    let workers = items::blocked_workers(core, &item.id).await?;
    if workers.is_empty() {
        return Ok(());
    }
    let author = match caller {
        Caller::Operator => "operator".to_owned(),
        Caller::Run { session, .. } => {
            let record = core.session(session.as_str()).await?;
            if record.kind == SessionKind::Task {
                format!(
                    "task:{}",
                    komo_kernel::types::handle::short_handle(record.root_conversation.get())
                )
            } else {
                format!("agent:{session}")
            }
        }
    };
    let closed = if verb == ItemVerb::Done {
        "完成"
    } else {
        "放弃"
    };
    'workers: for worker in workers {
        for goal in &worker.goals {
            if goal.id == item.id {
                continue;
            }
            match state.items.get(&goal.id).await {
                Ok(other) if !other.state.is_closed() => {
                    tracing::info!(item = %item.id, worker = %worker.handle, other = %other.id,
                        "worker 还带着未结案的事项，结案时不收尾它");
                    continue 'workers;
                }
                _ => {}
            }
        }
        let session = core.session(worker.session.as_str()).await?;
        core.stop_task(session.root_conversation).await?;
        let body = format!(
            "结案时自动收尾 worker #{}「{}」：它受阻交回后一直在「等你」（等派它的会话回话），事项已{closed}，\
             按 komo worker stop 停下，转为已交回",
            worker.handle, worker.title
        );
        core.harness
            .item_note(
                &core.engine,
                item.id.as_str(),
                author.clone(),
                body,
                Some(format!(
                    "settle:{}:{}:{}",
                    item.id, item.revision, worker.handle
                )),
            )
            .await
            .map_err(super::durable::sessions::SessionError::from)?;
    }
    Ok(())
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

    /// 派出的 worker 会话，`komo.task` 带着这些事项和这条 lastRun。
    async fn worker_for(
        core: &super::super::durable::DurableCore,
        title: &str,
        goals: &[&ItemId],
        last: Option<komo_runtime::durable::harness::orchestration::LastRun>,
    ) -> komo_kernel::durable::SessionRecord {
        use super::super::durable::sessions::NewSession;
        use komo_runtime::durable::harness::orchestration::{TaskDoc, store_task_doc};
        let (home, _) = core.main_session("assistant").await.unwrap();
        let mut spec = NewSession::new("assistant")
            .kind(SessionKind::Task)
            .title(title);
        spec.parent_session = Some(home.id.clone());
        let record = core.create_session(spec).await.unwrap();
        let doc = TaskDoc {
            parent: home.root_conversation,
            anchor: komo_kernel::durable::TaskId::new(1),
            title: title.into(),
            fork: false,
            model: None,
            effort: None,
            contracts: Default::default(),
            last_run: last,
            continued: None,
            stopped: false,
            goals: goals.iter().map(|id| id.as_str().to_owned()).collect(),
            workdir: None,
            keep_secs: None,
            session: None,
        };
        let root = record.root_conversation;
        core.engine
            .commit(move |tx| Box::pin(async move { store_task_doc(tx, root, &doc).await }))
            .await
            .unwrap();
        record
    }

    fn blocked_run() -> komo_runtime::durable::harness::orchestration::LastRun {
        komo_runtime::durable::harness::orchestration::LastRun {
            state: "completed".into(),
            ended_at: 1_700_000_000_000,
            final_message: Some("缺权限，等你定".into()),
            reason: None,
            status: Some("blocked".into()),
            rounds: Some(3),
        }
    }

    /// 结案时，名下受阻交回、停在「等你」的 worker 按 worker stop 收尾成「已交回」，时间线记一条
    /// 备注；在跑的不动；还带着别的未结案事项的不动。drop 同样收尾。
    #[tokio::test]
    async fn closing_an_item_settles_its_blocked_workers_and_notes_it() {
        use crate::service::durable::submit::InputRequest;
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::{TaskOutcome, TaskState};
        use komo_kernel::protocol::item::ItemAddRequest;
        use komo_kernel::types::item::ItemKind;

        let gate = Gate::new();
        let gateway = GatewayBuilder::new(&config_toml(""))
            .fake_llm(FakeLlm::new(vec![vec![
                call_round(1, "w-1", "gate", serde_json::json!({})),
                text_round(2, "好"),
            ]]))
            .tool(gate.tool())
            .start()
            .await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let idempotency = Idempotency::new();
        let add = |title: &str| ItemAddRequest {
            kind: ItemKind::Goal,
            title: title.into(),
            next: None,
            due: None,
            standard: None,
            description: None,
            schedule: None,
            session: None,
            run: None,
            request_key: None,
            done_means: Some("做完".into()),
        };
        let goal = state
            .items
            .add(&add("修 owl"), &Caller::Operator)
            .await
            .unwrap();
        let other = state
            .items
            .add(&add("还开着的"), &Caller::Operator)
            .await
            .unwrap();
        let dropped = state
            .items
            .add(&add("换域名"), &Caller::Operator)
            .await
            .unwrap();

        let blocked = worker_for(core, "受阻的", &[&goal.id], Some(blocked_run())).await;
        let shared = worker_for(
            core,
            "两头挂着",
            &[&goal.id, &other.id],
            Some(blocked_run()),
        )
        .await;
        let running = worker_for(core, "在跑的", &[&goal.id], None).await;
        let on_drop = worker_for(core, "放弃前受阻", &[&dropped.id], Some(blocked_run())).await;
        core.submit_input(&running.id, InputRequest::new("开工"))
            .await
            .unwrap();
        gate.wait_entered(1).await;

        let row = |id: &str| {
            let id = id.to_owned();
            async move {
                core.task_page_for_goal(true, None, None, None)
                    .await
                    .unwrap()
                    .tasks
                    .into_iter()
                    .find(|task| task.session.as_str() == id)
                    .unwrap()
            }
        };
        assert_eq!(row(&blocked.id).await.state, TaskState::Waiting);
        assert_eq!(row(&running.id).await.state, TaskState::Running);

        act(
            state,
            &idempotency,
            goal.id.clone(),
            ItemVerb::Done,
            ItemActionRequest {
                force: true,
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();

        let line = row(&blocked.id).await;
        assert_eq!(
            (line.state, line.outcome),
            (TaskState::Returned, Some(TaskOutcome::NotCompleted)),
            "受阻的转成已交回，同 worker stop"
        );
        assert_eq!(
            row(&running.id).await.state,
            TaskState::Running,
            "在跑的不动"
        );
        assert_eq!(
            row(&shared.id).await.state,
            TaskState::Waiting,
            "还带着未结案事项的不动"
        );
        let doc =
            komo_runtime::durable::harness::task_doc(&*core.storage, blocked.root_conversation)
                .await
                .unwrap()
                .unwrap();
        assert!(doc.stopped, "走的是 stop 的收尾：晚到事件不再起轮次");

        let handle = line.handle;
        let notes = super::super::items::notes_of(core, &goal.id).await.unwrap();
        let settled: Vec<_> = notes
            .iter()
            .filter(|note| note.body.contains("结案时自动收尾 worker"))
            .collect();
        assert_eq!(settled.len(), 1, "{notes:?}");
        assert!(
            settled[0].body.contains(&format!("#{handle}")),
            "{}",
            settled[0].body
        );
        assert!(
            settled[0].body.contains("「受阻的」"),
            "{}",
            settled[0].body
        );
        assert_eq!(settled[0].author, "operator");

        act(
            state,
            &idempotency,
            dropped.id.clone(),
            ItemVerb::Drop,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        assert_eq!(row(&on_drop.id).await.state, TaskState::Returned);
        let notes = super::super::items::notes_of(core, &dropped.id)
            .await
            .unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.body.contains("结案时自动收尾 worker")
                    && note.body.contains("已放弃")),
            "{notes:?}"
        );

        gate.release();
    }
}

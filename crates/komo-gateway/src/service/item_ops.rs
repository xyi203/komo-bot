//! Item 操作，由 HTTP 与内置工具共用（`docs/slim.md` §6）。

use std::sync::Arc;

use crate::item::{Caller, ItemFailure};
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::http::{
    ErrorCode, ItemActionRequest, ItemAddRequest, ItemDetail, ItemListQuery, ItemListResponse,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemChange, ItemError, ItemStatus, ItemVerb};

use super::durable::hooks;
use super::error::{OperationError, OperationResult};
use super::idempotency::{Idempotency, body_hash};
use super::items;
use super::state::GatewayState;

pub(crate) async fn list(
    state: &GatewayState,
    query: ItemListQuery,
) -> OperationResult<ItemListResponse> {
    if let Some(session) = &query.session {
        gate(state, session).await?;
    }
    let mut items = state.items.list(query.all).await.map_err(failure)?;
    let (attention, asks) =
        items::attention(state, &items, &items::ActivityData::load(state).await?).await?;
    items::show_open_asks(&mut items, &asks);
    let waiting = attention
        .iter()
        .filter_map(|(id, a)| a.intervention.as_ref().map(|w| (id.clone(), w.clone())))
        .collect();
    Ok(ItemListResponse {
        items,
        waiting,
        attention,
        asks,
    })
}

/// 一条事项的详情（写接口的回应；读详情页要的其余东西由 `GET /v1/matters/{id}` 补）。
pub(crate) async fn detail_of(_state: &GatewayState, item: Item) -> OperationResult<ItemDetail> {
    Ok(ItemDetail {
        item,
        overview: None,
        attention: None,
        automations: Vec::new(),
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
    let item = state.items.add(&request, &caller).await.map_err(failure)?;
    let detail = detail_of(state, item).await?;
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
    let core = state.core()?;
    // 还有 worker 在为它跑：完成要确认（`item done --force`）。
    if verb == ItemVerb::Done && !request.force {
        let current = state.items.get(&id).await.map_err(failure)?;
        let running = items::running_workers(core, &current).await?;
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
    let mut effective_request = request.clone();
    // 手动关联 worker：校验目标存在、确实是 worker、且没有归属其他 Item；删除允许清理失效旧链接。
    if verb == ItemVerb::Link
        && !effective_request.remove
        && let Some(komo_kernel::types::item::ItemLink::Worker { handle }) =
            effective_request.link.clone()
    {
        let canonical = items::resolve_worker_for_link(state, &id, &handle).await?;
        effective_request.link =
            Some(komo_kernel::types::item::ItemLink::Worker { handle: canonical });
    }
    let item = state
        .items
        .apply(&id, verb, &effective_request, &caller)
        .await
        .map_err(failure)?;
    // 进 waiting 带的说明记成一条评论（`docs/slim.md` §6.1：进入时要带一句说明）。
    if verb == ItemVerb::Set
        && request.status == Some(ItemStatus::Waiting)
        && let Some(note) = request.note.as_deref()
    {
        write_wait_note(state, &caller, &item, note).await?;
    }
    if matches!(verb, ItemVerb::Done | ItemVerb::Cancel) {
        journal_close(state, &caller, &item, verb).await;
        settle_blocked_workers(state, &caller, &item, verb).await;
    }
    let detail = detail_of(state, item).await?;
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// 评论的作者：终端里是操作者；Run 里是那个会话（worker 会话记成 `task:<短号>`）。
async fn author_of(state: &GatewayState, caller: &Caller) -> OperationResult<String> {
    Ok(match caller {
        Caller::Operator => "operator".to_owned(),
        Caller::Run { session, .. } => {
            let record = state.core()?.session(session.as_str()).await?;
            if record.kind == SessionKind::Task {
                format!(
                    "task:{}",
                    komo_kernel::types::handle::short_handle(record.root_conversation.get())
                )
            } else {
                format!("agent:{session}")
            }
        }
    })
}

async fn write_wait_note(
    state: &GatewayState,
    caller: &Caller,
    item: &Item,
    note: &str,
) -> OperationResult<()> {
    let core = state.core()?;
    let body = items::clean_text("等待说明", note, 2000)?;
    let author = author_of(state, caller).await?;
    core.harness
        .item_note(
            &core.engine,
            item.id.as_str(),
            author,
            format!("等待：{body}"),
            Some(format!("wait-note:{}:{}", item.id, item.revision)),
        )
        .await
        .map_err(super::durable::sessions::SessionError::from)?;
    Ok(())
}

/// 提问后推 `needs_you`（`ask` 成功之后调；已经在 needs_you 是空操作）。失败直接向上传播，不静默吞错。
pub(crate) async fn mark_asked(state: &GatewayState, id: &ItemId) -> OperationResult<()> {
    state
        .items
        .apply_internal(id, ItemChange::Asked)
        .await
        .map(|_| ())
        .map_err(failure)
}

/// Item 结案（done / canceled）时在当月 journal 记一行。记在动手的那个会话的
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

/// 结案（done / cancel）时收尾名下「等你」的 worker：受阻交回后在等派它的会话回话的，事项都结了就不会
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
    let workers = items::blocked_workers(core, item).await?;
    if workers.is_empty() {
        return Ok(());
    }
    let author = author_of(state, caller).await?;
    let closed = if verb == ItemVerb::Done {
        "完成"
    } else {
        "取消"
    };
    'workers: for worker in workers {
        let mut related: Vec<String> = worker
            .goals
            .iter()
            .map(|goal| goal.id.as_str().to_owned())
            .collect();
        if let Some(parent) = core
            .parent_goal(worker.dispatched_by.as_ref().map(SessionId::as_str))
            .await?
            && !related.iter().any(|existing| existing == &parent)
        {
            related.push(parent);
        }
        for other_id in related {
            if other_id == item.id.as_str() {
                continue;
            }
            match state.items.get(&ItemId::from_raw(other_id)).await {
                Ok(other) if !other.status.is_closed() => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::protocol::item::ItemAddRequest;

    fn add_request(title: &str) -> ItemAddRequest {
        ItemAddRequest {
            title: title.into(),
            done_means: Some("做完".into()),
            description: None,
            status: None,
            assignee: None,
            session: None,
            run: None,
            request_key: None,
        }
    }

    /// Item 关闭（done / canceled）自动在当月 journal 记一行；记在默认 Agent 名下（终端里动手）。
    #[tokio::test]
    async fn closing_an_item_appends_a_line_to_the_journal() {
        use crate::service::test_support::harness::FakeLlm;
        use crate::service::test_support::{TestGateway, config_toml};

        let gateway = TestGateway::with(&config_toml(""), FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let idempotency = Idempotency::new();
        let shipped = state
            .items
            .add(&add_request("盯 owl 发布"), &Caller::Operator)
            .await
            .unwrap();
        let canceled = state
            .items
            .add(&add_request("换域名"), &Caller::Operator)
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
            canceled.id.clone(),
            ItemVerb::Cancel,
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
            journal.contains(&format!("{} canceled 换域名", canceled.id)),
            "{journal}"
        );
        assert_eq!(journal.lines().count(), 2);
    }

    /// 进 waiting 带的说明记成一条评论；不带说明被拒。
    #[tokio::test]
    async fn waiting_records_its_note_as_a_comment() {
        use crate::service::test_support::harness::FakeLlm;
        use crate::service::test_support::{TestGateway, config_toml};

        let gateway = TestGateway::with(&config_toml(""), FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let idempotency = Idempotency::new();
        let item = state
            .items
            .add(&add_request("等 CI"), &Caller::Operator)
            .await
            .unwrap();
        assert!(
            act(
                state,
                &idempotency,
                item.id.clone(),
                ItemVerb::Set,
                ItemActionRequest {
                    status: Some(ItemStatus::Waiting),
                    ..ItemActionRequest::default()
                },
            )
            .await
            .is_err()
        );
        let detail = act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Set,
            ItemActionRequest {
                status: Some(ItemStatus::Waiting),
                note: Some("CI run 49083338527 跑完".into()),
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(detail.item.status, ItemStatus::Waiting);
        let notes = super::super::items::notes_of(core, &item.id).await.unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.body.contains("等待：CI run 49083338527 跑完")),
            "{notes:?}"
        );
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
    /// 备注；在跑的不动；还带着别的未结案事项的不动。cancel 同样收尾。
    #[tokio::test]
    async fn closing_an_item_settles_its_blocked_workers_and_notes_it() {
        use crate::service::durable::submit::InputRequest;
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::{TaskOutcome, TaskState};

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
        let goal = state
            .items
            .add(&add_request("修 owl"), &Caller::Operator)
            .await
            .unwrap();
        let other = state
            .items
            .add(&add_request("还开着的"), &Caller::Operator)
            .await
            .unwrap();
        let canceled = state
            .items
            .add(&add_request("换域名"), &Caller::Operator)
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
        let on_cancel = worker_for(core, "取消前受阻", &[&canceled.id], Some(blocked_run())).await;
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
            canceled.id.clone(),
            ItemVerb::Cancel,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        assert_eq!(row(&on_cancel.id).await.state, TaskState::Returned);
        let notes = super::super::items::notes_of(core, &canceled.id)
            .await
            .unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.body.contains("结案时自动收尾 worker")
                    && note.body.contains("已取消")),
            "{notes:?}"
        );

        gate.release();
    }

    /// 先独立派出、后来才 `item link --worker` 挂上的 worker（自己不带这个 Item 的键）：还在跑时
    /// `item done` 同样要 `--force`，与 Activity 按 links 归属一致。
    #[tokio::test]
    async fn a_running_worker_linked_later_still_needs_force_to_close() {
        use crate::service::durable::submit::InputRequest;
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::TaskState;
        use komo_kernel::types::item::ItemLink;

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
        let item = state
            .items
            .add(&add_request("先派后挂"), &Caller::Operator)
            .await
            .unwrap();
        let worker = worker_for(core, "独立派出的", &[], None).await;
        core.submit_input(&worker.id, InputRequest::new("开工"))
            .await
            .unwrap();
        gate.wait_entered(1).await;
        let task = core
            .task_page_for_goal(true, None, None, None)
            .await
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.session.as_str() == worker.id)
            .unwrap();
        assert_eq!(task.state, TaskState::Running);

        act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Link,
            ItemActionRequest {
                link: Some(ItemLink::Worker {
                    handle: task.handle.clone(),
                }),
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();

        let refused = act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .expect_err("还有 link 上的 worker 在跑，不能直接完成");
        assert!(
            format!("{refused:?}").contains(&format!("#{}", task.handle)),
            "{refused:?}"
        );

        gate.release();
    }

    /// 手动关联 worker：
    /// - 不存在、非 worker（主对话/普通对话/定时会话）明确拒绝；
    /// - 已被其他 Item 归属（派出时 goals、父定时继承、已有手动 links）明确拒绝；
    /// - 同 Item 重复关联幂等（不报错、不升版）；
    /// - 归属展示与结案查询在存量冲突数据下保持一致（goals / 父定时 优先于手动 links）；
    /// - `worker send --item` 不能抢走已手动关联到其他 Item 的 worker；
    /// - `--remove` 允许清理已失效的旧链接。
    #[tokio::test]
    async fn linking_a_worker_validates_target_ownership_and_keeps_views_consistent() {
        use super::super::durable::sessions::NewSession;
        use crate::service::test_support::harness::{FakeLlm, GatewayBuilder, config_toml};
        use komo_kernel::cron::{CronJob, JobStatus, TimeZone, Trigger};
        use komo_kernel::protocol::http::ActivityQuery;
        use komo_kernel::types::ids::CronJobId;
        use komo_kernel::types::item::ItemLink;

        let gateway = GatewayBuilder::new(&config_toml(""))
            .fake_llm(FakeLlm::new(vec![]))
            .start()
            .await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let idempotency = Idempotency::new();

        let item_a = state
            .items
            .add(&add_request("事项 A"), &Caller::Operator)
            .await
            .unwrap();
        let item_b = state
            .items
            .add(&add_request("事项 B"), &Caller::Operator)
            .await
            .unwrap();

        let (home, _) = core.main_session("assistant").await.unwrap();
        let normal = core
            .create_session(NewSession::new("assistant").title("普通对话"))
            .await
            .unwrap();
        let job_id = CronJobId::from_raw("cron-job-a");
        state
            .cron
            .put(CronJob {
                id: job_id.clone(),
                name: "A 的定时".into(),
                version: 1,
                trigger: Trigger::Cron {
                    expr: "0 * * * *".into(),
                    tz: TimeZone::utc(),
                },
                prompt: "检查".into(),
                command: None,
                precheck: None,
                workdir: None,
                status: JobStatus::Active,
                overlap: Default::default(),
                model: None,
                effort: None,
                skills: Vec::new(),
                notify: Default::default(),
                max_rounds: None,
                next_run_at: None,
                last_error: None,
                item: Some(item_a.id.clone()),
                once: false,
                until: None,
                wake: None,
            })
            .await
            .unwrap();
        let cron_session = core
            .create_session(
                NewSession::new("assistant")
                    .kind(SessionKind::Cron)
                    .source(format!("cron:{job_id}"))
                    .title("定时运行"),
            )
            .await
            .unwrap();

        let handle_of = |record: &komo_kernel::durable::SessionRecord| {
            komo_kernel::types::handle::short_handle(record.root_conversation.get())
        };
        let link_req = |handle: &str, remove: bool| ItemActionRequest {
            link: Some(ItemLink::Worker {
                handle: handle.to_owned(),
            }),
            remove,
            ..ItemActionRequest::default()
        };

        // 1. 不存在的目标被拒。
        let err = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req("no-such-worker", false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::NotFound, "{err:?}");

        // 2. 非 worker（主对话 / 普通对话 / 定时会话）被拒。
        for (sess, expect_word) in [
            (&home, "主对话"),
            (&normal, "对话"),
            (&cron_session, "定时会话"),
        ] {
            let err = act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&handle_of(sess), false),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0.code, ErrorCode::InvalidRequest, "{err:?}");
            assert!(err.0.message.contains(expect_word), "{err:?}");
        }

        // 3. 合法关联无归属 worker -> 成功；同 Item 重复关联幂等（不升版）。
        let free_worker = worker_for(core, "自由的", &[], None).await;
        let free_handle = handle_of(&free_worker);
        let linked = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap();
        assert_eq!(linked.item.revision, 2);
        let again = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap();
        assert_eq!(again.item.revision, 2);

        // 4. 已被手动关联到 A 的 worker，再关联到 B 被拒；`worker send --item B` 同样被拒。
        let conflict = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(conflict.0.code, ErrorCode::Conflict, "{conflict:?}");
        assert!(
            conflict.0.message.contains(item_a.id.as_str()),
            "{conflict:?}"
        );

        let send_conflict = items::check_worker_send_item(
            state,
            home.root_conversation,
            &free_handle,
            item_b.id.as_str(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            send_conflict.0.code,
            ErrorCode::Conflict,
            "{send_conflict:?}"
        );

        // 5. 派出时已归属 A 的 worker，关联到 B 被拒，关联到 A 幂等成功。
        let owned_worker = worker_for(core, "A 派出的", &[&item_a.id], None).await;
        let owned_handle = handle_of(&owned_worker);
        let err = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&owned_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
        assert!(
            act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&owned_handle, false),
            )
            .await
            .is_ok()
        );

        // 6. 父定时继承 A 的 worker，关联到 B 被拒，关联到 A 幂等成功。
        let mut cron_worker_spec = NewSession::new("assistant")
            .kind(SessionKind::Task)
            .title("定时派出的");
        cron_worker_spec.parent_session = Some(cron_session.id.clone());
        let cron_worker = core.create_session(cron_worker_spec).await.unwrap();
        let cron_worker_handle = handle_of(&cron_worker);
        let err = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&cron_worker_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
        assert!(
            act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&cron_worker_handle, false),
            )
            .await
            .is_ok()
        );

        // 7. 存量冲突数据一致性：绕过校验强行在 B 上写一条指向 owned_worker 的旧 link，
        // `item_workers` 与 `activity::overview` 都应仍把 owned_worker 归给 A。
        state
            .items
            .apply(
                &item_b.id,
                ItemVerb::Link,
                &link_req(&owned_handle, false),
                &Caller::Operator,
            )
            .await
            .unwrap();
        let item_a_now = state.items.get(&item_a.id).await.unwrap();
        let item_b_now = state.items.get(&item_b.id).await.unwrap();
        let a_workers = items::item_workers(core, &item_a_now).await.unwrap();
        let b_workers = items::item_workers(core, &item_b_now).await.unwrap();
        assert!(
            a_workers.iter().any(|w| w.handle == owned_handle),
            "owned_worker 归 A：{a_workers:?}"
        );
        assert!(
            !b_workers.iter().any(|w| w.handle == owned_handle),
            "存量冲突 link 不能让 B 接管 A 的 worker：{b_workers:?}"
        );

        let activity = super::super::activity::overview(state, ActivityQuery::default())
            .await
            .unwrap();
        let row_a = activity
            .tracked
            .items
            .iter()
            .find(|r| r.matter.id == item_a.id)
            .unwrap();
        let row_b = activity
            .tracked
            .items
            .iter()
            .find(|r| r.matter.id == item_b.id)
            .unwrap();
        assert_eq!(row_a.attached_count, 3, "free + owned + cron_worker 都归 A");
        assert_eq!(
            row_b.attached_count, 0,
            "存量冲突 link 不能让 B 显示 A 的 worker"
        );

        // 8. 详情页与 Activity 一致：A 详情能看到手动挂上的 free_worker，B 详情看不到 owned_worker。
        let (status_a, detail_a) = gateway
            .get_json(&format!("/v1/matters/{}", item_a.id))
            .await;
        assert_eq!(status_a, 200, "{detail_a}");
        let acts_a = detail_a["overview"]["activity"].as_array().unwrap();
        assert!(
            acts_a
                .iter()
                .any(|entry| entry["task"]["handle"].as_str() == Some(free_handle.as_str())),
            "手动关联的无主 worker 应出现在 A 详情里：{acts_a:?}"
        );
        let (status_b, detail_b) = gateway
            .get_json(&format!("/v1/matters/{}", item_b.id))
            .await;
        assert_eq!(status_b, 200, "{detail_b}");
        let acts_b = detail_b["overview"]["activity"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert!(
            !acts_b
                .iter()
                .any(|entry| entry["task"]["handle"].as_str() == Some(owned_handle.as_str())),
            "A 的 worker 不应出现在 B 详情里：{acts_b:?}"
        );

        // 9. `--remove` 可以摘掉存量失效/冲突链接。
        let removed = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&owned_handle, true),
        )
        .await
        .unwrap();
        assert!(removed.item.links.is_empty());

        // 10. `mark_asked` 遇到已结案事项直接报错，不静默吞掉。
        act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        let err = mark_asked(state, &item_b.id)
            .await
            .expect_err("已结案事项 mark_asked 必须报错");
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
    }
}

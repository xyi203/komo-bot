use crate::chat::sessions::NewSession;
use crate::durable::DurableCore;
use crate::idempotency::Idempotency;
use crate::item::items;
use crate::item::ops::*;
use crate::item_manager::Caller;
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::http::{ErrorCode, ItemActionRequest};
use komo_kernel::protocol::item::ItemAddRequest;
use komo_kernel::protocol::item::ItemShowQuery;
use komo_kernel::types::ids::{ItemId, RunId, SessionId};
use komo_kernel::types::item::{ItemEvent, ItemEventKind, ItemStatus, ItemVerb};
use komo_kernel::types::memory::EvidenceRef;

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
    use crate::test_support::harness::{FakeLlm, TestGateway, bare_config_toml};

    let gateway = TestGateway::with(&bare_config_toml(""), FakeLlm::new(vec![])).await;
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
        state.item_ops(),
        &idempotency,
        shipped.id.clone(),
        ItemVerb::Done,
        ItemActionRequest::default(),
    )
    .await
    .unwrap();
    act(
        state.item_ops(),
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
        files.journal_path(crate::automation::tidy_up::today(state.automations())),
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
    use crate::test_support::harness::{FakeLlm, TestGateway, bare_config_toml};

    let gateway = TestGateway::with(&bare_config_toml(""), FakeLlm::new(vec![])).await;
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
            state.item_ops(),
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
        state.item_ops(),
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
    let notes = items::notes_of(core, &item.id).await.unwrap();
    assert!(
        notes
            .iter()
            .any(|note| note.body.contains("等待：CI run 49083338527 跑完")),
        "{notes:?}"
    );
}

/// 派出的 worker 会话，`komo.task` 带着这些事项和这条 lastRun。
async fn worker_for(
    core: &DurableCore,
    title: &str,
    goals: &[&ItemId],
    last: Option<komo_runtime::durable::harness::orchestration::LastRun>,
) -> komo_kernel::durable::SessionRecord {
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
        secrets: Vec::new(),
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
    use crate::chat::submit::InputRequest;
    use crate::test_support::Gate;
    use crate::test_support::harness::{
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

    let faults = &state.chats().state.faults;
    let row = |id: &str| {
        let id = id.to_owned();
        async move {
            core.task_page_for_goal(faults, true, None, None, None)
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
        state.item_ops(),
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
    let doc = komo_runtime::durable::harness::task_doc(&*core.storage, blocked.root_conversation)
        .await
        .unwrap()
        .unwrap();
    assert!(doc.stopped, "走的是 stop 的收尾：晚到事件不再起轮次");

    let handle = line.handle;
    let notes = items::notes_of(core, &goal.id).await.unwrap();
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
        state.item_ops(),
        &idempotency,
        canceled.id.clone(),
        ItemVerb::Cancel,
        ItemActionRequest::default(),
    )
    .await
    .unwrap();
    assert_eq!(row(&on_cancel.id).await.state, TaskState::Returned);
    let notes = items::notes_of(core, &canceled.id).await.unwrap();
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
    use crate::chat::submit::InputRequest;
    use crate::test_support::Gate;
    use crate::test_support::harness::{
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
        .task_page_for_goal(&state.chats().state.faults, true, None, None, None)
        .await
        .unwrap()
        .tasks
        .into_iter()
        .find(|task| task.session.as_str() == worker.id)
        .unwrap();
    assert_eq!(task.state, TaskState::Running);

    act(
        state.item_ops(),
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
        state.item_ops(),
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
    use crate::test_support::harness::{FakeLlm, GatewayBuilder, config_toml};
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
            bot: None,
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
        state.item_ops(),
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
            state.item_ops(),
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
        state.item_ops(),
        &idempotency,
        item_a.id.clone(),
        ItemVerb::Link,
        link_req(&free_handle, false),
    )
    .await
    .unwrap();
    assert_eq!(linked.item.revision, 2);
    let again = act(
        state.item_ops(),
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
        state.item_ops(),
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

    let send_conflict = crate::worker::item_check::check_worker_send_item(
        state.workers(),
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
        state.item_ops(),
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
            state.item_ops(),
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
        state.item_ops(),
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
            state.item_ops(),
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
    let a_workers = items::item_workers(core, &state.chats().state.faults, &item_a_now)
        .await
        .unwrap();
    let b_workers = items::item_workers(core, &state.chats().state.faults, &item_b_now)
        .await
        .unwrap();
    assert!(
        a_workers.iter().any(|w| w.handle == owned_handle),
        "owned_worker 归 A：{a_workers:?}"
    );
    assert!(
        !b_workers.iter().any(|w| w.handle == owned_handle),
        "存量冲突 link 不能让 B 接管 A 的 worker：{b_workers:?}"
    );

    let activity = state
        .activity()
        .overview(ActivityQuery::default())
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
    let detail_a = state
        .item_ops()
        .show(item_a.id.clone(), ItemShowQuery::default())
        .await
        .expect("A 详情读得出");
    let acts_a = detail_a.overview.map(|o| o.activity).unwrap_or_default();
    assert!(
        acts_a
            .iter()
            .any(|entry| entry.task.handle == free_handle.as_str()),
        "手动关联的无主 worker 应出现在 A 详情里：{acts_a:?}"
    );
    let detail_b = state
        .item_ops()
        .show(item_b.id.clone(), ItemShowQuery::default())
        .await
        .expect("B 详情读得出");
    let acts_b = detail_b.overview.map(|o| o.activity).unwrap_or_default();
    assert!(
        !acts_b
            .iter()
            .any(|entry| entry.task.handle == owned_handle.as_str()),
        "A 的 worker 不应出现在 B 详情里：{acts_b:?}"
    );

    // 9. `--remove` 可以摘掉存量失效/冲突链接。
    let removed = act(
        state.item_ops(),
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
        state.item_ops(),
        &idempotency,
        item_b.id.clone(),
        ItemVerb::Done,
        ItemActionRequest::default(),
    )
    .await
    .unwrap();
    let err = mark_asked(state.item_ops(), &item_b.id)
        .await
        .expect_err("已结案事项 mark_asked 必须报错");
    assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
}

/// 加历史之前的存量：建出、结案都由事项本身补，标 derived；结案归最后一条核对的会话。
#[test]
fn old_items_get_derived_created_and_closed() {
    use komo_kernel::types::item::NewItem;
    use komo_kernel::types::memory::{Evidence, Provenance};

    let t0 = jiff::Timestamp::constant(1_793_260_800, 0);
    let mut item = NewItem {
        title: "把图标换掉".into(),
        done_means: None,
        description: None,
        status: ItemStatus::InProgress,
        assignee: None,
    }
    .build(ItemId::from_raw("g-1"), t0)
    .unwrap();
    let closed = t0 + jiff::SignedDuration::from_hours(2);
    item.status = ItemStatus::Done;
    item.closed_at = Some(closed);
    item.evidence.push(Evidence {
        reference: EvidenceRef::Check {
            session: SessionId::from_raw("sess-9"),
            run: RunId::from_raw("run-9"),
            note: "核对过".into(),
        },
        provenance: Provenance::UserStatement,
        observed_at: closed,
        extracted_from_run: None,
    });
    let history = history_of(&item, Vec::new());
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].kind, ItemEventKind::Created);
    assert!(history.iter().all(|e| e.derived));
    assert_eq!(history[1].to, ItemStatus::Done);
    assert_eq!(history[1].at, closed);
    assert_eq!(history[1].session, Some(SessionId::from_raw("sess-9")));
}

/// 记下了的不重复补。
#[test]
fn recorded_history_is_kept_as_is() {
    use komo_kernel::types::item::NewItem;

    let t0 = jiff::Timestamp::constant(1_793_260_800, 0);
    let mut item = NewItem {
        title: "把图标换掉".into(),
        done_means: None,
        description: None,
        status: ItemStatus::InProgress,
        assignee: None,
    }
    .build(ItemId::from_raw("g-1"), t0)
    .unwrap();
    item.status = ItemStatus::Done;
    item.closed_at = Some(t0 + jiff::SignedDuration::from_hours(1));
    let recorded = vec![
        ItemEvent {
            kind: ItemEventKind::Created,
            at: t0,
            from: None,
            to: ItemStatus::InProgress,
            session: None,
            bot: None,
            derived: false,
        },
        ItemEvent {
            kind: ItemEventKind::State,
            at: item.closed_at.unwrap(),
            from: Some(ItemStatus::InProgress),
            to: ItemStatus::Done,
            session: None,
            bot: None,
            derived: false,
        },
    ];
    let history = history_of(&item, recorded);
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|e| !e.derived));
}

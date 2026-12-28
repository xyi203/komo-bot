use crate::item::items::*;
use crate::item_manager::Caller;
use crate::item_manager::ItemManager;
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemStatus};

struct ToggleFailRepo {
    inner: std::sync::Arc<dyn komo_kernel::traits::ItemRepo>,
    fail_put: std::sync::Mutex<Option<komo_kernel::traits::RepoError>>,
}

#[async_trait::async_trait]
impl komo_kernel::traits::ItemRepo for ToggleFailRepo {
    async fn get(&self, id: &ItemId) -> Result<Option<Item>, komo_kernel::traits::RepoError> {
        self.inner.get(id).await
    }
    async fn list(
        &self,
        include_closed: bool,
    ) -> Result<Vec<Item>, komo_kernel::traits::RepoError> {
        self.inner.list(include_closed).await
    }
    async fn put(
        &self,
        item: Item,
        expected_revision: Option<u32>,
    ) -> Result<Item, komo_kernel::traits::RepoError> {
        if let Some(error) = self.fail_put.lock().unwrap().take() {
            return Err(error);
        }
        self.inner.put(item, expected_revision).await
    }
    async fn chat(&self, id: &ItemId) -> Result<Option<String>, komo_kernel::traits::RepoError> {
        self.inner.chat(id).await
    }
    async fn chats(&self) -> Result<Vec<(ItemId, String)>, komo_kernel::traits::RepoError> {
        self.inner.chats().await
    }
    async fn set_chat(
        &self,
        id: &ItemId,
        chat: Option<String>,
    ) -> Result<(), komo_kernel::traits::RepoError> {
        self.inner.set_chat(id, chat).await
    }
    async fn set_assignee(
        &self,
        id: &ItemId,
        assignee: Option<String>,
    ) -> Result<(), komo_kernel::traits::RepoError> {
        self.inner.set_assignee(id, assignee).await
    }
    async fn events(
        &self,
        id: &ItemId,
    ) -> Result<Vec<komo_kernel::types::item::ItemEvent>, komo_kernel::traits::RepoError> {
        self.inner.events(id).await
    }
}

/// 答复的第二步状态更新失败必须向上传播；重试（重复答复）在无其他未答问题时把卡住的
/// `needs_you` 修回 `in_progress`；若已有新问题未答，重放旧答复不会误清 `needs_you`。
#[tokio::test]
async fn answer_propagates_status_error_and_repeated_answer_heals_only_when_no_ask_is_open() {
    use crate::item::notes::{Ask, item_ask};
    use crate::test_support::Gate;
    use crate::test_support::harness::{
        FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
    };
    use komo_kernel::protocol::http::ItemAddRequest;
    use komo_kernel::types::item::ItemChange;
    use komo_runtime::durable::harness::CliCaller;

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
    let (home, _) = core.main_session("assistant").await.unwrap();
    let fake_repo = std::sync::Arc::new(ToggleFailRepo {
        inner: std::sync::Arc::new(komo_store::TursoItemRepo::new(state.db.clone())),
        fail_put: std::sync::Mutex::new(None),
    });
    let items = ItemManager::new(
        fake_repo.clone(),
        std::sync::Arc::new(komo_runtime::durable::memory::DurableSessionEvents::new(
            std::sync::Arc::clone(&core.storage),
        )),
        std::sync::Arc::clone(&state.clock),
    );

    let created = items
        .add(
            &ItemAddRequest {
                title: "要不要回滚".into(),
                done_means: Some("确认方案".into()),
                description: None,
                status: None,
                assignee: None,
                session: None,
                run: None,
                request_key: None,
            },
            &Caller::Operator,
        )
        .await
        .unwrap();
    let run = core
        .submit_input(&home.id, crate::chat::submit::InputRequest::new("先问一下"))
        .await
        .unwrap();
    gate.wait_entered(1).await;
    let who = CliCaller {
        conversation: home.root_conversation,
        run: komo_kernel::durable::SubmissionId::new(run.run.as_str().parse().unwrap_or(1)),
    };

    let q1 = item_ask(
        core,
        &who,
        created.id.as_str(),
        Ask {
            secret: None,
            author: format!("agent:{}", home.id),
            session: SessionId::from_raw(home.id.clone()),
            question: "回滚吗？".into(),
            options: vec!["回滚".into(), "观察".into()],
            recommend: Some("观察".into()),
            replace: None,
        },
        "ask-q1".into(),
    )
    .await
    .unwrap()
    .unwrap();
    items
        .apply_internal(&created.id, ItemChange::Asked)
        .await
        .unwrap();
    assert_eq!(
        items.get(&created.id).await.unwrap().status,
        ItemStatus::NeedsYou
    );

    // 注入第二步写状态失败：answer_question_with 必须返回 Err，而不是静默吞掉。
    *fake_repo.fail_put.lock().unwrap() =
        Some(komo_kernel::traits::RepoError::Other("disk full".into()));
    let err = answer_question_with(
        core,
        &items,
        &created.id,
        &q1.id,
        "观察",
        Some("ans-1".into()),
    )
    .await
    .expect_err("第二步更新状态失败必须报错");
    assert!(err.0.message.contains("disk full"), "{err:?}");
    assert_eq!(
        items.get(&created.id).await.unwrap().status,
        ItemStatus::NeedsYou,
        "状态暂时卡在 needs_you"
    );

    // 原样重试（重复答复）：因已无未答问题，应把状态修回 in_progress。
    let retried = answer_question_with(
        core,
        &items,
        &created.id,
        &q1.id,
        "观察",
        Some("ans-1".into()),
    )
    .await
    .unwrap();
    assert!(retried.repeated);
    assert_eq!(
        items.get(&created.id).await.unwrap().status,
        ItemStatus::InProgress,
        "重复答复应修回 in_progress"
    );

    // 再问一个新问题 q2 并推进 needs_you；重放旧答复 q1 不得误清 needs_you。
    let q2 = item_ask(
        core,
        &who,
        created.id.as_str(),
        Ask {
            secret: None,
            author: format!("agent:{}", home.id),
            session: SessionId::from_raw(home.id.clone()),
            question: "再确认一次？".into(),
            options: vec!["好".into(), "不行".into()],
            recommend: None,
            replace: None,
        },
        "ask-q2".into(),
    )
    .await
    .unwrap()
    .unwrap();
    items
        .apply_internal(&created.id, ItemChange::Asked)
        .await
        .unwrap();
    let replayed = answer_question_with(
        core,
        &items,
        &created.id,
        &q1.id,
        "观察",
        Some("ans-1".into()),
    )
    .await
    .unwrap();
    assert!(replayed.repeated);
    assert_eq!(
        items.get(&created.id).await.unwrap().status,
        ItemStatus::NeedsYou,
        "仍有未答 q2，重放 q1 答复不得清掉 needs_you"
    );

    // 回答 q2 后回到 in_progress。
    answer_question_with(
        core,
        &items,
        &created.id,
        &q2.id,
        "好",
        Some("ans-2".into()),
    )
    .await
    .unwrap();
    assert_eq!(
        items.get(&created.id).await.unwrap().status,
        ItemStatus::InProgress
    );
    gate.release();
}

/// 提问 → 答复唤醒提问的会话：模型收到的那条输入**逐字**是唤醒抬头（`wake_text`）——
/// 问的是哪个 Item、哪个问题、问了什么、答了什么、答的是不是推荐项。
/// （原 runtime `an_answer_wakes_the_asking_session_…` 用 `text_of(..).contains(..)` 断言收到的文字；
/// 搬离 runtime 时退成只看状态，这里补回来，且比 contains 更严：整段相等。）
#[tokio::test]
async fn an_answer_wakes_the_asking_session_with_the_wake_text_as_model_input() {
    use crate::chat::submit::InputRequest;
    use crate::test_support::Gate;
    use crate::test_support::harness::{
        DEFAULT_BOT_ID, FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
    };
    use komo_kernel::protocol::http::{ItemAddRequest, ItemAnswerRequest, ItemAskRequest};
    use komo_kernel::types::ids::RequestKey;
    use komo_kernel::types::turn::Role;

    let gate = Gate::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "w-1", "gate", serde_json::json!({})),
        text_round(2, "好"),
    ]]);
    let gateway = GatewayBuilder::new(&config_toml(""))
        .fake_llm(std::sync::Arc::clone(&llm))
        .tool(gate.tool())
        .start()
        .await;
    let state = gateway.state();
    let core = state.core().unwrap();
    let (home, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let item = state
        .items
        .add(
            &ItemAddRequest {
                title: "owl 发布观察".into(),
                done_means: Some("确认方案".into()),
                description: None,
                status: None,
                assignee: None,
                session: None,
                run: None,
                request_key: None,
            },
            &Caller::Operator,
        )
        .await
        .unwrap();

    // 提问必须发生在一轮真实在跑的 Run 里：先让那一轮停在 `gate` 工具上。
    let accepted = core
        .submit_input(&home.id, InputRequest::new("先问一下").request_id("wake-1"))
        .await
        .unwrap();
    gate.wait_entered(1).await;
    let asked = state
        .item_ops()
        .ask(
            item.id.clone(),
            ItemAskRequest {
                secret: None,
                question: "是否现在放量？".into(),
                options: vec!["放量".into(), "先等".into()],
                recommend: Some("放量".into()),
                replace: None,
                session: Some(SessionId::from_raw(home.id.clone())),
                run: Some(accepted.run.clone()),
                request_key: Some(RequestKey::new("wake-ask-1")),
            },
        )
        .await
        .expect("提问得了");
    gate.release();
    crate::test_support::harness::wait_run(core, &accepted.run).await;
    assert_eq!(
        llm.requests.lock().unwrap().len(),
        1,
        "答复之前只有提问那一轮"
    );

    let answered = state
        .item_ops()
        .answer(
            item.id.clone(),
            ItemAnswerRequest {
                question: asked.note.id.clone(),
                answer: "放量".into(),
                session: None,
                run: None,
                request_key: Some(RequestKey::new("wake-ans-1")),
            },
        )
        .await
        .expect("答得了");
    assert!(answered.text.contains("已唤醒"), "{}", answered.text);

    // 唤醒的那一轮是第二次模型请求；除去宿主追加在输入之后的 [Item] 块，最后一条用户消息就是唤醒抬头。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while llm.requests.lock().unwrap().len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "等了 20 秒没有唤醒那一轮"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let expected = super::notes::wake_text(
        &format!("{}「{}」", item.id, item.title),
        asked.note.id.as_str(),
        &asked.note.body,
        "放量",
        true,
    );
    let received = llm.requests.lock().unwrap()[1]
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == Role::User)
        .filter_map(|message| message.text.clone())
        .find(|text| !text.starts_with("[Item]"))
        .expect("唤醒那一轮有用户消息");
    assert_eq!(received, expected);
}

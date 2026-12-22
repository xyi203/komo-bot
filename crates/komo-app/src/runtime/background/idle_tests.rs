use crate::runtime::background::idle::*;
use crate::test_support::harness::{DEFAULT_BOT_ID, FakeLlm, Home, config_toml, text_round};
use komo_kernel::durable::storage::EntryQuery;
use komo_kernel::types::ids::SessionId;
use std::collections::HashMap;

#[tokio::test]
async fn settled_main_is_compacted_only_after_the_idle_deadline() {
    let home = Home::with_config(&config_toml(
        "[compaction]\nenabled = true\nidle_context_tokens = 3000\nkeep_recent_tokens = 1\nmemo_token_estimate = 100",
    ));
    let llm = FakeLlm::new(vec![
        vec![text_round(1, "第一轮完成")],
        vec![text_round(1, "第二轮完成")],
        vec![text_round(1, &"早期工作的摘要".repeat(50))],
        vec![text_round(1, "接着做")],
    ]);
    let gw = home.start(llm.clone()).await;
    let core = gw.state().core().unwrap();
    let (main, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let session = SessionId::from_raw(&main.id);
    for (key, text) in [("first", "a".repeat(24000)), ("second", "继续".into())] {
        let run = gw.submit(&session, key, &text).await.run;
        gw.wait_terminal(&run).await;
    }
    let last = core.session(&main.id).await.unwrap().last_message_ms();
    let mut config = gw.state().snapshot().compaction.clone();
    let before = llm.turns();
    let mut checked = HashMap::new();
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 299_999,
        &mut checked,
    )
    .await
    .unwrap();
    config.idle_secs = 0;
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 300_000,
        &mut checked,
    )
    .await
    .unwrap();
    config.idle_secs = 300;
    config.enabled = false;
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 300_000,
        &mut checked,
    )
    .await
    .unwrap();
    assert_eq!(llm.turns(), before);
    config.enabled = true;
    config.idle_context_tokens = 100_000;
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 300_000,
        &mut checked,
    )
    .await
    .unwrap();
    assert_eq!(llm.turns(), before);
    assert!(checked.contains_key(&main.id));
    config.idle_context_tokens = 3000;
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 300_000,
        &mut checked,
    )
    .await
    .unwrap();
    sweep(
        core,
        &gw.state().chats().state.faults,
        &config,
        last + 400_000,
        &mut checked,
    )
    .await
    .unwrap();
    assert_eq!(llm.turns(), before + 1);
    let tail = core
        .storage
        .scan_entries(&EntryQuery::new(main.current_branch), 1, None)
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    assert_eq!(tail.data.unwrap()["reason"], "idle");
    let run = gw.submit(&session, "after", "再继续").await.run;
    gw.wait_terminal(&run).await;
    let request = format!("{:?}", llm.requests.lock().unwrap().last().unwrap());
    assert!(request.contains("早期工作的摘要"));
    assert!(request.contains("第二轮完成"));
    assert!(!request.contains(&"a".repeat(1000)));
    gw.stop().await;
}

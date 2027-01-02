//! Bot 由外部 agent 驱动（`docs/acp.md` §6）：真的起一台 app 和一个假 agent，用户在 Komo 里说话。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::http::{CardActRequest, CardChoice};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::status::RunState;
use serde_json::Value;

use crate::test_support::harness::{Gw, Home};
use crate::test_support::{FakeLlm, config_toml, text_round};

struct World {
    home: Home,
    _script: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let script = tempfile::tempdir().unwrap();
        let path = script.path().join("fake_agent.py");
        std::fs::write(&path, komo_tools::acp::FAKE_AGENT).unwrap();
        let agents = format!(
            "[acp.agents.fake]\ncommand = \"python3\"\nargs = ['{}', '--agy']\nmodels = [\"small\", \"large\"]\n",
            path.display()
        );
        World {
            home: Home::with_config(&config_toml(&agents)),
            _script: script,
        }
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.workspace().join(name)).unwrap_or_default()
    }

    /// agent 收到的请求里这个方法的那些，按先后。
    fn received(&self, method: &str) -> Vec<Value> {
        let log = self.file("agent.log");
        let requests = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap());
        requests
            .filter(|request| request["method"] == method)
            .map(|request| request["params"].clone())
            .collect()
    }

    fn prompts(&self) -> Vec<String> {
        let prompts = self.received("session/prompt").into_iter();
        prompts
            .map(|params| params["prompt"][0]["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

async fn pick(gw: &Gw, session: &SessionId, alias: &str) {
    let core = &gw.state().durable;
    core.set_model(
        session.as_str(),
        Some(alias.into()),
        None,
        Default::default(),
    )
    .await
    .unwrap();
}

/// 说一句，等这一轮完，返回它的回答。
async fn say(gw: &Gw, session: &SessionId, text: &str) -> String {
    let accepted = gw.submit(session, text, text).await;
    let detail = gw.wait_terminal(&accepted.run).await;
    detail.final_message.unwrap_or_default()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..800 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("没等到：{what}");
}

#[tokio::test]
async fn the_agent_answers_in_one_session_with_the_bots_persona_and_model() {
    let world = World::new();
    let llm = FakeLlm::new(vec![]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake/large").await;
    assert_eq!(say(&gw, &session, "say one\nrun true").await, "one");
    assert_eq!(say(&gw, &session, "say two").await, "two");

    assert_eq!(world.received("session/new").len(), 1);
    assert_eq!(world.received("session/resume")[0]["sessionId"], "s1");
    let chosen = world.received("session/set_model");
    assert!(chosen.iter().all(|set| set["modelId"] == "large"));
    let system = world.received("session/new")[0]["_meta"]["antigravity"]["systemPrompt"]["append"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(system.contains("你是 Komo Bot") && system.contains("保持 MEMORY 最新"));
    assert!(!system.contains("codemode"), "{system}");
    let prompts = world.prompts();
    assert!(prompts[1].ends_with("say two"), "{prompts:?}");
    assert!(!prompts[1].contains("say one"), "说过的不重复：{prompts:?}");
    assert!(llm.requests.lock().unwrap().is_empty(), "没有问过别的模型");
    gw.stop().await;
}

#[tokio::test]
async fn switching_models_keeps_both_sides_informed() {
    let world = World::new();
    let llm = FakeLlm::new(vec![
        vec![text_round(1, "plain one")],
        vec![text_round(1, "plain two")],
    ]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    assert_eq!(say(&gw, &session, "first").await, "plain one");

    pick(&gw, &session, "fake").await;
    assert_eq!(say(&gw, &session, "say agent one").await, "agent one");
    let opening = &world.prompts()[0];
    assert!(
        opening.contains("用户：first") && opening.contains("你：plain one"),
        "{opening}"
    );

    pick(&gw, &session, "main").await;
    assert_eq!(say(&gw, &session, "second").await, "plain two");
    let seen = format!("{:?}", llm.requests.lock().unwrap().last().unwrap());
    assert!(seen.contains("agent one"), "{seen}");
    assert!(seen.contains("工具只有一个：codemode"), "{seen}");

    pick(&gw, &session, "fake").await;
    assert_eq!(say(&gw, &session, "say agent two").await, "agent two");
    let missed = &world.prompts()[1];
    assert!(
        missed.contains("用户：second") && missed.contains("你：plain two"),
        "{missed}"
    );
    assert!(!missed.contains("plain one"), "它听过的不再说：{missed}");
    assert_eq!(world.received("session/new").len(), 1);
    gw.stop().await;
}

#[tokio::test]
async fn a_restart_says_where_it_stopped_and_never_repeats_the_turn() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake").await;
    let text = "run echo ran >> ran\nhang";
    let run = gw.submit(&session, "k1", text).await.run;
    until("它动手了", || !world.file("child.pid").is_empty()).await;
    gw.stop().await;

    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let told = gw.wait_terminal(&run).await.final_message.unwrap();
    assert!(
        told.contains("中途重启") && told.contains("echo ran"),
        "{told}"
    );
    assert_eq!(world.file("ran"), "ran\n");
    assert_eq!(world.prompts().len(), 1);

    assert_eq!(say(&gw, &session, "say went on").await, "went on");
    assert_eq!(world.received("session/resume")[0]["sessionId"], "s1");
    let prompt = &world.prompts()[1];
    assert!(prompt.contains("没做完就断了"), "{prompt}");
    gw.stop().await;
}

#[tokio::test]
async fn stopping_a_turn_leaves_nothing_running_and_the_session_usable() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake").await;
    let run = gw.submit(&session, "k1", "hang").await.run;
    until("它动手了", || !world.file("child.pid").is_empty()).await;
    let core = &gw.state().durable;
    assert!(core.cancel_run(session.as_str()).await.unwrap());
    assert_eq!(
        gw.wait_terminal(&run).await.summary.state,
        RunState::Cancelled
    );
    let child = world.file("child.pid");
    let alive = || {
        let probe = std::process::Command::new("kill")
            .args(["-0", &child])
            .output();
        probe.unwrap().status.success()
    };
    until("它起的进程也没了", || !alive()).await;

    assert_eq!(say(&gw, &session, "say again").await, "again");
    assert_eq!(world.received("session/resume")[0]["sessionId"], "s1");
    gw.stop().await;
}

#[tokio::test]
async fn a_risky_step_waits_for_the_card_and_goes_on_after_it() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake").await;
    let push = "echo ran >> pushed; git push /nowhere/repo main";
    let told = say(&gw, &session, &format!("say begun\nrun {push}")).await;
    assert!(told.contains("begun") && told.contains("卡片"), "{told}");
    assert_eq!(world.file("pushed"), "");

    let cards = gw.state().cards();
    let open = cards.open().await.unwrap();
    assert_eq!(open.len(), 1);
    let request = CardActRequest {
        choice: CardChoice::Once,
        mail: None,
    };
    cards.act(&open[0].id, request).await.unwrap();
    until("被叫醒", || world.prompts().len() == 2).await;
    assert!(world.prompts()[1].contains("允许"), "{:?}", world.prompts());
    say(&gw, &session, &format!("run {push}")).await;
    assert_eq!(world.file("pushed"), "ran\n", "同意过的那一步做了一次");
    gw.stop().await;
}

#[tokio::test]
async fn a_lost_session_starts_over_with_the_conversation_so_far() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake").await;
    assert_eq!(say(&gw, &session, "say one").await, "one");
    std::fs::remove_file(world.home.workspace().join("agent-sessions.json")).unwrap();
    assert_eq!(say(&gw, &session, "say two").await, "two");
    let opening = world.prompts().pop().unwrap();
    assert!(
        opening.contains("用户：say one") && opening.contains("你：one"),
        "{opening}"
    );
    gw.stop().await;
}

#[tokio::test]
async fn what_it_never_heard_is_told_once_it_starts() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let session = gw.open_session().await;
    pick(&gw, &session, "fake").await;
    say(&gw, &session, "say one").await;
    let script = world._script.path().join("fake_agent.py");
    let good = std::fs::read(&script).unwrap();
    std::fs::write(&script, "import sys; sys.exit('broken')").unwrap();
    let told = say(&gw, &session, "say lost").await;
    assert!(told.contains("什么都没做"), "{told}");
    std::fs::write(&script, good).unwrap();
    say(&gw, &session, "say back").await;
    let prompt = world.prompts().pop().unwrap();
    assert!(prompt.contains("用户：say lost"), "{prompt}");
    assert_eq!(world.received("session/new").len(), 1);
    gw.stop().await;
}

/// 派出去的任务没人盯着，用主模型；它是从 agent 驱动的对话里派的也一样。
#[tokio::test]
async fn a_background_task_runs_on_the_plain_model() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let request = komo_kernel::protocol::http::BotUpdateRequest {
        model: Some("fake".into()),
        ..Default::default()
    };
    let bots = gw.state().bots();
    bots.update(crate::test_support::DEFAULT_BOT_ID, request)
        .await
        .unwrap();
    let config = gw.state().snapshot();
    let profile = &config.agent.agents[crate::test_support::DEFAULT_BOT_ID];
    let worker = crate::chat::agent_env::worker_model(&config, profile);
    assert_eq!(
        (worker.driver(), &worker.model),
        (None, &config.model.model)
    );
    let session = gw.open_session().await;
    assert_eq!(
        say(&gw, &session, "say mine").await,
        "mine",
        "对话仍由它驱动"
    );
    gw.stop().await;
}

#[tokio::test]
async fn a_read_only_bot_is_driven_but_only_looks() {
    let world = World::new();
    let gw = world.home.start(FakeLlm::new(vec![])).await;
    let request = komo_kernel::protocol::http::BotUpdateRequest {
        model: Some("fake".into()),
        sandbox: Some("read-only".into()),
        ..Default::default()
    };
    let bots = gw.state().bots();
    bots.update(crate::test_support::DEFAULT_BOT_ID, request)
        .await
        .unwrap();
    let session = gw.open_session().await;
    let seen = world.home.workspace().join("seen");
    std::fs::write(&seen, "before").unwrap();
    let seen = seen.display();

    assert_eq!(
        say(&gw, &session, &format!("run cat {seen}\nsay looked")).await,
        "looked"
    );
    let steps = [
        "run echo ran >> ran".to_owned(),
        "run git push /nowhere/repo main".to_owned(),
        format!("edit {seen}"),
        format!("delete {seen}"),
        "mystery thing".to_owned(),
    ];
    for step in &steps {
        let told = say(&gw, &session, &format!("{step}\nsay went on")).await;
        assert!(told.contains("设成了只读"), "{step}: {told}");
        assert!(!told.contains("went on"), "{step}: {told}");
    }
    assert_eq!(world.file("seen"), "before");
    assert_eq!(world.file("ran"), "");
    assert!(gw.state().cards().open().await.unwrap().is_empty());
    let system = &world.received("session/resume")[0]["_meta"]["antigravity"]["systemPrompt"];
    assert!(
        system["append"].as_str().unwrap().contains("设成了只读"),
        "{system}"
    );
    gw.stop().await;
}

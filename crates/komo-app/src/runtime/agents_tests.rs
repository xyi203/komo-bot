//! 把活交给别的 agent 走全流程（`docs/acp.md`）：真的起一台 app 和一个假 agent，用户在卡片上点。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::http::{
    BotUpdateRequest, Card, CardActRequest, CardChoice, CardContent,
};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::turn::{LlmError, Round};
use serde_json::{Value, json};

use crate::test_support::harness::{Gw, Home};
use crate::test_support::{DEFAULT_BOT_ID, FakeLlm, call_round, config_toml, text_round};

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
            "[acp.agents.fake]\ncommand = \"python3\"\nargs = ['{}']\ndescription = \"会写代码\"\n",
            path.display()
        );
        World {
            home: Home::with_config(&config_toml(&agents)),
            _script: script,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.home.workspace().join(name)
    }

    fn lines(&self, name: &str) -> usize {
        std::fs::read_to_string(self.file(name)).map_or(0, |text| text.lines().count())
    }
}

/// 调一次 `tools.agent`，然后说一句。
fn hand(call: &str, args: Value) -> Vec<Result<Round, LlmError>> {
    vec![call_round(1, call, "agent", args), text_round(2, "好")]
}

fn fake(prompt: &str) -> Value {
    json!({ "agent": "fake", "prompt": prompt })
}

async fn say(gw: &Gw, session: &SessionId, key: &str) {
    let accepted = gw.submit(session, key, "交给它").await;
    gw.wait_terminal(&accepted.run).await;
}

async fn cards(gw: &Gw) -> Vec<Card> {
    gw.state().cards().open().await.unwrap()
}

async fn click(gw: &Gw, card: &Card, choice: CardChoice) {
    let request = CardActRequest { choice, mail: None };
    gw.state().cards().act(&card.id, request).await.unwrap();
}

fn heard(llm: &FakeLlm) -> String {
    format!("{:?}", llm.inputs.lock().unwrap())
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
async fn ordinary_work_runs_and_a_risky_step_waits_for_the_user_in_the_same_session() {
    let world = World::new();
    let push = "echo ran >> pushed; git push /nowhere/repo main";
    let llm = FakeLlm::new(vec![
        hand(
            "c1",
            fake(&format!("say begun\nrun echo hi > plain\nrun {push}")),
        ),
        hand(
            "c2",
            json!({ "agent": "fake", "session": "s1", "prompt": format!("run {push}\nrun {push}") }),
        ),
    ]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    assert_eq!(world.lines("plain"), 1, "普通命令不问");
    assert_eq!(world.lines("pushed"), 0, "点之前不执行");
    let told = heard(&llm);
    assert!(told.contains("begun") && told.contains("s1"), "{told}");

    let open = cards(&gw).await;
    assert_eq!(open.len(), 1);
    let CardContent::Confirm(confirm) = &open[0].content else {
        panic!("{open:?}");
    };
    assert!(confirm.title.starts_with("fake 要"), "{}", confirm.title);
    assert_eq!(confirm.detail, push, "用户看到的是整条命令");
    assert!(confirm.always.is_some());

    click(&gw, &open[0], CardChoice::Once).await;
    until("被叫醒后推了一次", || world.lines("pushed") == 1).await;
    for _ in 0..400 {
        if !cards(&gw).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(cards(&gw).await.len(), 1, "同一次调用里的第二回另问");
    assert_eq!(world.lines("pushed"), 1, "一次允许只管一回");
    gw.stop().await;
}

#[tokio::test]
async fn deleting_outside_asks_and_komo_state_is_never_touched() {
    let world = World::new();
    let outside = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let kept = outside.path().join("kept");
    std::fs::write(&kept, "x").unwrap();
    let state = world.home.path().join(".env");
    let llm = FakeLlm::new(vec![
        hand("c1", fake(&format!("edit mine\ndelete {}", kept.display()))),
        hand("c2", fake(&format!("edit {}", state.display()))),
        hand("c3", fake("mystery 开个会")),
    ]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;

    say(&gw, &session, "k1").await;
    assert_eq!(
        std::fs::read_to_string(world.file("mine")).unwrap(),
        "changed"
    );
    assert!(kept.exists());
    assert_eq!(cards(&gw).await.len(), 1, "工作目录外的删除要问");

    say(&gw, &session, "k2").await;
    assert_ne!(std::fs::read_to_string(&state).unwrap(), "changed");
    assert_eq!(cards(&gw).await.len(), 1, "不给改的不出卡片");
    assert!(heard(&llm).contains("不能改"), "{}", heard(&llm));

    say(&gw, &session, "k3").await;
    assert_eq!(cards(&gw).await.len(), 2, "看不懂的要问");
    gw.stop().await;
}

#[tokio::test]
async fn scripts_find_the_agent_and_read_what_it_said() {
    let world = World::new();
    let code = "text(await api('agent'));\n\
                const r = await tools.agent({ agent: 'fake', prompt: 'say hello' });\n\
                text(`${r.status}|${r.result.session}|${r.text}`);";
    let llm = FakeLlm::new(vec![vec![
        call_round(
            1,
            "c1",
            "codemode",
            json!({ "description": "交给它", "code": code }),
        ),
        text_round(2, "好"),
    ]]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let told = heard(&llm);
    assert!(told.contains("completed|s1|hello"), "{told}");
    assert!(told.contains("fake（会写代码）"), "{told}");
    gw.stop().await;
}

#[tokio::test]
async fn a_read_only_bot_cannot_hand_work_out() {
    let world = World::new();
    let llm = FakeLlm::new(vec![hand("c1", fake("run echo hi > plain"))]);
    let gw = world.home.start(Arc::clone(&llm)).await;
    let request = BotUpdateRequest {
        sandbox: Some("read-only".into()),
        ..Default::default()
    };
    let bots = gw.state().bots();
    bots.update(DEFAULT_BOT_ID, request).await.unwrap();
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    assert_eq!(world.lines("plain"), 0);
    assert!(heard(&llm).contains("只读"), "{}", heard(&llm));
    gw.stop().await;
}

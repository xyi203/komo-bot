//! 先问再做走全流程（`docs/confirm.md`）：真的起一台 app，由脚本化的模型调工具，用户在卡片上点。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::http::{
    BotUpdateRequest, Card, CardActRequest, CardChoice, CardContent, ErrorCode,
};
use komo_kernel::types::ids::SessionId;
use serde_json::json;

use crate::error::OperationError;
use crate::notify::NotifyEvent;
use crate::test_support::harness::{Gw, Home, TestGateway};
use crate::test_support::{DEFAULT_BOT_ID, FakeLlm, call_round, config_toml, text_round};

type Script = Vec<Result<komo_kernel::types::turn::Round, komo_kernel::types::turn::LlmError>>;

/// 跑一条命令，然后说一句。
fn script(call: &str, command: &str) -> Script {
    vec![
        call_round(1, call, "bash", json!({ "command": command })),
        text_round(2, "好"),
    ]
}

/// 要先问的命令，跑了就在文件里留一行。推送的目标不存在，什么也推不出去。
fn push(ran: &Path) -> String {
    format!(
        "echo ran >> {}; git push /nowhere/repo main || true",
        ran.display()
    )
}

fn runs(ran: &Path) -> usize {
    std::fs::read_to_string(ran).map_or(0, |text| text.lines().count())
}

async fn say(gw: &Gw, session: &SessionId, key: &str) {
    let accepted = gw.submit(session, key, "推一下").await;
    gw.wait_terminal(&accepted.run).await;
}

async fn cards(gw: &Gw) -> Vec<Card> {
    gw.state().cards().open().await.unwrap()
}

async fn click(gw: &Gw, card: &Card, choice: CardChoice) -> Result<String, OperationError> {
    let request = CardActRequest { choice, mail: None };
    let reply = gw.state().cards().act(&card.id, request).await?;
    Ok(reply.text)
}

/// 等被叫醒的那一轮跑完：会话里一共跑完了这么多轮。
async fn wait_turns(gw: &Gw, session: &SessionId, turns: usize) {
    for _ in 0..400 {
        let events = gw.events(session).await;
        let ended = events.iter().filter(|event| {
            matches!(
                event.payload,
                komo_kernel::events::EventPayload::RunCompleted(_)
            )
        });
        if ended.count() >= turns {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("没等到第 {turns} 轮");
}

fn heard(llm: &FakeLlm) -> String {
    format!("{:?}", llm.inputs.lock().unwrap())
}

#[tokio::test]
async fn a_risky_command_waits_for_the_user_and_an_approval_is_good_for_one_run() {
    let home = Home::new();
    let ran = home.workspace().join("ran");
    let push = push(&ran);
    let llm = FakeLlm::new(vec![
        script("c1", &push),
        script("c2", &push),
        script("c3", &push),
    ]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    assert_eq!(runs(&ran), 0, "点之前不执行");
    assert!(heard(&llm).contains("要用户同意"), "{}", heard(&llm));

    let open = cards(&gw).await;
    assert_eq!(open.len(), 1);
    let CardContent::Confirm(confirm) = &open[0].content else {
        panic!("{open:?}");
    };
    assert_eq!(confirm.detail, push, "用户看到的是整条命令");
    assert!(confirm.always.is_some());

    assert_eq!(
        click(&gw, &open[0], CardChoice::Once).await.unwrap(),
        "允许这次"
    );
    wait_turns(&gw, &session, 2).await;
    assert_eq!(runs(&ran), 1, "被叫醒后照原样执行");
    assert!(cards(&gw).await.is_empty());
    let again = click(&gw, &open[0], CardChoice::Once).await.unwrap_err();
    assert_eq!(again.0.code, ErrorCode::Conflict, "一张卡片只能点一次");

    say(&gw, &session, "k2").await;
    assert_eq!(runs(&ran), 1, "只放行一次，下次再问");
    assert_eq!(cards(&gw).await.len(), 1);
    gw.stop().await;
}

#[tokio::test]
async fn an_approval_covers_only_the_command_the_user_saw_and_survives_a_restart() {
    let home = Home::new();
    let ran = home.workspace().join("ran");
    let push = push(&ran);
    let gw = home.start(FakeLlm::new(vec![script("c1", &push)])).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    gw.stop().await;

    let other = format!("{push}; echo more");
    let llm = FakeLlm::new(vec![script("c2", &other), script("c3", &push)]);
    let gw = home.start(Arc::clone(&llm)).await;
    let open = cards(&gw).await;
    assert_eq!(open.len(), 1, "重启后卡片还在");
    click(&gw, &open[0], CardChoice::Once).await.unwrap();
    wait_turns(&gw, &session, 2).await;
    assert_eq!(runs(&ran), 0, "换了一条命令就要重新问");
    assert_eq!(cards(&gw).await.len(), 1);
    say(&gw, &session, "k2").await;
    assert_eq!(runs(&ran), 1, "同意过的那条还能用");
    gw.stop().await;
}

#[tokio::test]
async fn always_is_remembered_until_the_user_takes_it_back() {
    let home = Home::new();
    let ran = home.workspace().join("ran");
    let push = push(&ran);
    let scripts = ["c1", "c2", "c3", "c4"].map(|call| script(call, &push));
    let llm = FakeLlm::new(scripts.into());
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let open = cards(&gw).await;
    click(&gw, &open[0], CardChoice::Always).await.unwrap();
    wait_turns(&gw, &session, 2).await;
    say(&gw, &session, "k2").await;
    assert_eq!(runs(&ran), 2);
    assert!(cards(&gw).await.is_empty());

    let rules = gw.state().cards().permissions().await.unwrap().rules;
    assert_eq!(rules.len(), 1);
    let left = gw.state().cards().forget(&rules[0].id).await.unwrap();
    assert!(left.rules.is_empty());
    say(&gw, &session, "k3").await;
    assert_eq!(runs(&ran), 2, "删掉规则就重新问");
    assert_eq!(cards(&gw).await.len(), 1);
    gw.stop().await;
}

#[tokio::test]
async fn a_refusal_is_told_to_the_bot_and_nothing_runs() {
    let home = Home::new();
    let outside = tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap();
    let keep = outside.path().join("keep");
    std::fs::write(&keep, "x").unwrap();
    let delete = format!("rm {}", keep.display());
    let llm = FakeLlm::new(vec![script("c1", &delete)]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let open = cards(&gw).await;
    let always = click(&gw, &open[0], CardChoice::Always).await.unwrap_err();
    assert_eq!(
        always.0.code,
        ErrorCode::InvalidRequest,
        "工作目录以外的删除每次都要问"
    );
    click(&gw, &open[0], CardChoice::No).await.unwrap();
    wait_turns(&gw, &session, 2).await;
    let text = format!("{:?}", gw.events(&session).await);
    assert!(text.contains("答：不允许"), "{text}");
    assert!(keep.exists());
    assert!(cards(&gw).await.is_empty());
    gw.stop().await;
}

#[tokio::test]
async fn asking_twice_shows_one_card_and_one_notice() {
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", json!({ "command": "git push" })),
        call_round(2, "c2", "bash", json!({ "command": "git push" })),
        text_round(3, "好"),
    ]]);
    let mut gw = TestGateway::with(&config_toml(""), Arc::clone(&llm)).await;
    let (_, run) = gw.say("推一下", "k1").await;
    gw.wait_run(&run).await;
    assert_eq!(gw.state().cards().open().await.unwrap().len(), 1);
    let notices = gw.notifier().events();
    let posted = notices
        .iter()
        .filter(|event| matches!(event, NotifyEvent::CardPosted { .. }))
        .count();
    assert_eq!(posted, 1, "{notices:?}");
    gw.stop().await;
}

#[tokio::test]
async fn a_scheduled_check_may_not_do_what_needs_asking() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(
            1,
            "c1",
            "task",
            json!({ "action": "schedule", "every": "1h", "prompt": "看看", "precheck": "git push" }),
        ),
        text_round(2, "好"),
    ]]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    assert!(heard(&llm).contains("没人能点同意"), "{}", heard(&llm));
    gw.stop().await;
}

async fn set_sandbox(gw: &Gw, sandbox: &str) {
    let request = BotUpdateRequest {
        sandbox: Some(sandbox.into()),
        ..Default::default()
    };
    let bots = gw.state().bots();
    bots.update(DEFAULT_BOT_ID, request).await.unwrap();
}

#[tokio::test]
async fn a_read_only_bot_looks_but_changes_nothing_until_it_is_set_back() {
    let home = Home::new();
    let ran = home.workspace().join("ran");
    let seen = home.workspace().join("seen");
    std::fs::create_dir_all(home.workspace()).unwrap();
    std::fs::write(&seen, "看得到\n").unwrap();
    let append = format!("echo ran >> {}", ran.display());
    let edit = json!({
        "path": seen,
        "edits": [{ "match_text": "看得到", "replace_text": "改掉了" }],
    });
    let llm = FakeLlm::new(vec![
        vec![
            call_round(1, "c1", "bash", json!({ "command": append })),
            call_round(2, "c2", "bash", json!({ "command": push(&ran) })),
            call_round(3, "c3", "edit", edit),
            call_round(
                4,
                "c4",
                "bash",
                json!({ "command": format!("cat {} | head -1", seen.display()) }),
            ),
            text_round(5, "好"),
        ],
        script("c5", &append),
    ]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    set_sandbox(&gw, "read-only").await;
    say(&gw, &session, "k1").await;
    assert_eq!(runs(&ran), 0, "一条也没执行");
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "看得到\n");
    assert!(cards(&gw).await.is_empty(), "只读时直接拒绝，不出卡片");
    let told = heard(&llm);
    assert_eq!(told.matches("用户把你设成了只读").count(), 3, "{told}");
    assert!(told.contains("看得到"), "查看的命令照常跑：{told}");

    set_sandbox(&gw, "full").await;
    say(&gw, &session, "k2").await;
    assert_eq!(runs(&ran), 1, "改回自动，不用重启");
    gw.stop().await;
}

#[tokio::test]
async fn a_read_only_bot_can_plan_and_remember_but_not_hand_the_change_to_something_else() {
    let home = Home::new();
    let schedule = |precheck: &str| json!({ "action": "schedule", "every": "1h", "prompt": "看看", "precheck": precheck });
    let refused = [
        ("task", schedule("python3 fix.py")),
        (
            "task",
            json!({ "action": "start", "title": "改", "prompt": "改", "cwd": "." }),
        ),
        ("context", json!({ "action": "send_mail", "card": "c1" })),
    ];
    let allowed = [
        ("task", schedule("git status")),
        (
            "memory",
            json!({ "action": "edit", "ops": [{ "add": "喜欢简短" }] }),
        ),
    ];
    for (expect, calls) in [(true, &refused[..]), (false, &allowed[..])] {
        for (tool, args) in calls {
            let llm = FakeLlm::new(vec![vec![
                call_round(1, "c1", tool, args.clone()),
                text_round(2, "好"),
            ]]);
            let gw = home.start(Arc::clone(&llm)).await;
            let session = gw.open_session().await;
            set_sandbox(&gw, "read-only").await;
            say(&gw, &session, &format!("{tool}{args}")).await;
            let told = heard(&llm);
            assert_eq!(told.contains("设成了只读"), expect, "{args}: {told}");
            assert!(expect || told.contains("is_error: false"), "{args}: {told}");
            gw.stop().await;
        }
    }
}

#[tokio::test]
async fn work_a_read_only_bot_hands_out_is_read_only_too() {
    let home = Home::new();
    let ran = home.workspace().join("ran");
    let llm = FakeLlm::finisher("好");
    let start = json!({ "action": "start", "title": "子任务", "prompt": "写一行" });
    llm.when(
        "派出去",
        vec![call_round(1, "c1", "task", start), text_round(2, "派了")],
    );
    let append = format!("echo ran >> {}", ran.display());
    llm.when("写一行", script("c2", &append));
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    set_sandbox(&gw, "read-only").await;
    let accepted = gw.submit(&session, "k1", "派出去").await;
    gw.wait_terminal(&accepted.run).await;
    for _ in 0..400 {
        if heard(&llm).contains("设成了只读") {
            assert_eq!(runs(&ran), 0);
            gw.stop().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("派出去的任务没有被拦下：{}", heard(&llm));
}

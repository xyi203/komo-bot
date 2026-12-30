//! 保险库走全流程（`docs/vault.md` §7）：真的起一台 app、真的跑命令，值哪里都不留。

use std::collections::BTreeMap;
use std::path::Path;

use komo_kernel::durable::{SessionKind, TaskId};
use komo_kernel::protocol::http::{
    ErrorCode, ItemAddRequest, ItemAnswerRequest, ItemAskRequest, SECRET_DECLINED, SECRET_SAVED,
    VaultPutRequest,
};
use komo_kernel::types::ids::RequestKey;
use komo_kernel::types::item::ItemStatus;
use komo_runtime::durable::harness::orchestration::{TaskDoc, store_task_doc};
use komo_tools::vault::SecretEnv;

use crate::App;
use crate::chat::agent_env::secrets;
use crate::chat::sessions::NewSession;
use crate::idempotency::Idempotency;
use crate::notify::NotifyEvent;
use crate::test_support::harness::{Gw, Home, TestGateway};
use crate::test_support::{FakeLlm, call_round, text_round};

const VALUE: &str = "fake-secret-0123456789abcdef";

fn save(app: &App, name: &str, bots: Option<Vec<String>>) {
    let request = VaultPutRequest {
        value: Some(VALUE.into()),
        note: Some("发版用".into()),
        bots,
    };
    secrets::put(&app.base, name, request).unwrap();
}

/// 目录下所有文件里有没有这串字节。
fn found_in(dir: &Path, needle: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            hits.extend(found_in(&path, needle));
        } else if let Ok(bytes) = std::fs::read(&path)
            && bytes
                .windows(needle.len())
                .any(|part| part == needle.as_bytes())
        {
            hits.push(path.display().to_string());
        }
    }
    hits
}

fn bash(command: &str, secrets: &[&str]) -> serde_json::Value {
    serde_json::json!({ "command": command, "secrets": secrets })
}

/// 跑一轮脚本，返回每次工具调用交给模型的正文。
async fn run(gw: &Gw, llm: &FakeLlm, key: &str) -> Vec<String> {
    let session = gw.open_session().await;
    let accepted = gw.submit(&session, key, "开始").await;
    gw.wait_terminal(&accepted.run).await;
    let inputs = std::mem::take(&mut *llm.inputs.lock().unwrap());
    inputs
        .iter()
        .map(|input| format!("{input:?}"))
        .filter(|input| input != "First")
        .collect()
}

/// 命令拿到了真值；它把值打印出来、写进文件再用 `read` 读回来，模型、数据库、输出文件里都没有。
/// 重启之后照样能用。
#[tokio::test]
async fn a_secret_is_used_by_name_and_its_value_stays_nowhere() {
    let home = Home::new();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("written");
    let write = format!(
        "echo length=${{#TOKEN}}; echo \"$TOKEN\"; echo \"$TOKEN\" >&2; echo \"key=$TOKEN\" > {}",
        file.display()
    );
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", bash(&write, &["TOKEN"])),
        call_round(2, "c2", "read", serde_json::json!({ "path": file })),
        call_round(3, "c3", "bash", bash("echo [$TOKEN]", &[])),
        text_round(4, "好了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    save(gw.state(), "TOKEN", None);
    let seen = run(&gw, &llm, "k1").await;
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(
        seen[0].contains(&format!("length={}", VALUE.len())),
        "{seen:?}"
    );
    assert!(seen[0].contains("［TOKEN 已遮掉］"), "{seen:?}");
    assert!(seen[1].contains("key=［TOKEN 已遮掉］"), "{seen:?}");
    assert!(seen[2].contains("[]"), "没写名字就没有：{seen:?}");
    assert!(!seen.concat().contains(VALUE), "{seen:?}");
    assert!(
        std::fs::read_to_string(&file).unwrap().contains(VALUE),
        "写进文件的是真值，遮的只是输出"
    );
    gw.stop().await;
    assert_eq!(found_in(home.path(), VALUE), Vec::<String>::new());
    assert_ne!(found_in(home.path(), "length=28"), Vec::<String>::new());

    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", bash("echo length=${#TOKEN}", &["TOKEN"])),
        text_round(2, "好了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let seen = run(&gw, &llm, "k2").await;
    assert!(
        seen[0].contains(&format!("length={}", VALUE.len())),
        "{seen:?}"
    );
    gw.stop().await;
}

/// Komo 自己用的密钥：Bot 点不了名、清单里没有，从别处读到了也遮掉。
#[tokio::test]
async fn komos_own_keys_cannot_be_asked_for_and_are_masked() {
    let home = Home::new();
    let env = home.path().join(".env");
    std::fs::write(&env, format!("KOMO_LLM_API_KEY={VALUE}\n")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let copy = outside.path().join("copy");
    std::fs::write(&copy, VALUE).unwrap();
    let cat = format!("echo ran; cat {}", copy.display());
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", bash("echo ran", &["KOMO_LLM_API_KEY"])),
        call_round(2, "c2", "bash", bash(&cat, &[])),
        text_round(3, "好了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let app = gw.state();
    let secrets = app.config.secrets();
    assert_eq!(secrets.get("KOMO_LLM_API_KEY"), Some(VALUE));
    let loaded_at = app.config.current().loaded_at;
    let newer = |file: &komo_kernel::protocol::config::SourceFile| file.mtime > loaded_at;
    assert!(
        !app.config.sources().stamps().iter().any(newer),
        "启动时收走密钥不该报成「文件改了但没装上」"
    );
    assert!(app.vault.list().unwrap().secrets.is_empty());

    let seen = run(&gw, &llm, "k1").await;
    assert!(seen[0].contains("Komo 自己用的密钥"), "{seen:?}");
    assert!(seen[1].contains("［KOMO_LLM_API_KEY 已遮掉］"), "{seen:?}");
    assert!(!seen.concat().contains(VALUE), "{seen:?}");
    gw.stop().await;
    assert_eq!(found_in(home.path(), VALUE), Vec::<String>::new());
}

/// 没有的、没准这个 Bot 用的，命令不跑，报错说清下一步。
#[tokio::test]
async fn a_bot_only_gets_what_it_was_allowed() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", bash("echo ran", &["ABSENT"])),
        call_round(2, "c2", "bash", bash("echo ran", &["MINE", "THEIRS"])),
        text_round(3, "好了"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let app = gw.state();
    let me = app.snapshot().agent.default_bot.clone();
    save(app, "MINE", Some(vec![me]));
    let nobody = VaultPutRequest {
        value: Some(VALUE.into()),
        bots: Some(vec!["没有这个".into()]),
        ..Default::default()
    };
    assert!(secrets::put(&app.base, "THEIRS", nobody.clone()).is_err());
    // 别的 Bot 后来被删了，它的密钥也不会变成人人可用。
    app.vault.put("THEIRS", nobody, app.clock.now()).unwrap();

    let session = gw.open_session().await;
    let listed = secrets::list(&app.base, Some(&session)).await.unwrap();
    let names: Vec<&str> = listed.secrets.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["MINE"]);
    assert_eq!(
        secrets::list(&app.base, None).await.unwrap().secrets.len(),
        2
    );

    let seen = run(&gw, &llm, "k1").await;
    assert!(
        seen[0].contains("没有 ABSENT") && seen[0].contains("secret: 名字"),
        "{seen:?}"
    );
    assert!(seen[1].contains("没准这个 Bot 用"), "{seen:?}");
    gw.stop().await;
}

/// 在自己代码副本里干活的任务，只有派出时点了名的。
#[tokio::test]
async fn a_task_in_its_own_copy_gets_only_what_it_was_given() {
    let gateway = TestGateway::start().await;
    let app = gateway.state();
    for name in ["GIVEN", "OTHER"] {
        save(app, name, None);
    }
    let copy = app.home.join("worktrees").join("w-test");
    std::fs::create_dir_all(&copy).unwrap();
    let core = &app.durable;
    let agent = app.snapshot().agent.default_bot.clone();
    let parent = core
        .create_session(NewSession::new(agent.clone()))
        .await
        .unwrap();
    let task = core
        .create_session(NewSession::new(agent).kind(SessionKind::Task))
        .await
        .unwrap();
    let root = task.root_conversation;
    let doc = TaskDoc {
        parent: parent.root_conversation,
        anchor: TaskId::new(1),
        title: "改代码".into(),
        fork: false,
        model: None,
        effort: None,
        contracts: BTreeMap::new(),
        last_run: None,
        continued: None,
        stopped: false,
        goals: Vec::new(),
        workdir: Some(copy.display().to_string()),
        keep_secs: None,
        secrets: vec!["GIVEN".into()],
        session: None,
    };
    core.engine
        .commit(move |tx| Box::pin(async move { store_task_doc(tx, root, &doc).await }))
        .await
        .unwrap();

    let usable = secrets::usable(&app.base, root).await.unwrap();
    assert_eq!(
        usable.reveal(&app.base, &["GIVEN".into()]),
        Ok(SecretEnv::new([("GIVEN".to_owned(), VALUE.to_owned())]))
    );
    let refused = usable.reveal(&app.base, &["OTHER".into()]).unwrap_err();
    assert!(
        refused.contains("没准它用 OTHER") && refused.contains("受阻"),
        "{refused}"
    );
    // 收回之后，派出时给过的也不行。
    app.vault.remove("GIVEN").unwrap();
    let usable = secrets::usable(&app.base, root).await.unwrap();
    assert!(usable.reveal(&app.base, &["GIVEN".into()]).is_err());
}

/// 对话里要密钥：卡片只收两句话，密钥本身发过来会被拒绝，不会记进事项。
#[tokio::test]
async fn asking_for_a_secret_never_records_what_was_typed() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "bash", bash("sleep 5", &[])),
        text_round(2, "等你填"),
    ]]);
    let gw = home.start(llm.clone()).await;
    let app = gw.state();
    let session = gw.open_session().await;
    let accepted = gw.submit(&session, "k1", "发版").await;
    let item = app
        .item_ops()
        .add(
            &Idempotency::default(),
            ItemAddRequest {
                title: "发版".into(),
                done_means: Some("发出去".into()),
                description: None,
                status: None,
                assignee: None,
                session: None,
                run: None,
                request_key: None,
            },
        )
        .await
        .unwrap()
        .item;
    let ask = |secret: &str, key: &str, replace: Option<&str>| ItemAskRequest {
        question: "发版要用 GitHub 令牌".into(),
        options: vec![],
        recommend: None,
        secret: Some(secret.into()),
        replace: replace.map(str::to_owned),
        session: Some(session.clone()),
        run: Some(accepted.run.clone()),
        request_key: Some(RequestKey::new(key)),
    };
    let ops = app.item_ops();
    assert!(
        ops.ask(item.id.clone(), ask("KOMO_X", "a0", None))
            .await
            .is_err()
    );
    let asked = ops
        .ask(item.id.clone(), ask("TOKEN", "a1", None))
        .await
        .unwrap();
    assert_eq!(asked.note.secret.as_deref(), Some("TOKEN"));

    let answer = |text: &str| ItemAnswerRequest {
        question: asked.note.id.clone(),
        answer: text.into(),
        session: None,
        run: None,
        request_key: None,
    };
    let typed = ops
        .answer(item.id.clone(), answer(VALUE))
        .await
        .unwrap_err();
    assert_eq!(typed.code(), ErrorCode::InvalidRequest);
    let early = ops.answer(item.id.clone(), answer(SECRET_SAVED)).await;
    assert_eq!(early.unwrap_err().code(), ErrorCode::Conflict);
    save(app, "TOKEN", None);
    ops.answer(item.id.clone(), answer(SECRET_SAVED))
        .await
        .unwrap();
    let shown = ops.show(item.id.clone(), Default::default()).await.unwrap();
    assert_eq!(shown.item.status, ItemStatus::InProgress);

    // 第二次要别的，用户不给。
    let again = ops
        .ask(item.id.clone(), ask("OTHER", "a2", None))
        .await
        .unwrap();
    let declined = ItemAnswerRequest {
        question: again.note.id,
        ..answer(SECRET_DECLINED)
    };
    ops.answer(item.id.clone(), declined).await.unwrap();

    let notified = gw.running.notifier.events().into_iter().any(|event| {
        matches!(event, NotifyEvent::ItemAsked { question, options, .. }
            if question.contains("网页上填") && options.is_empty())
    });
    assert!(notified);
    gw.stop().await;
    assert_eq!(found_in(home.path(), VALUE), Vec::<String>::new());
}

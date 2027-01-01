//! 用户单独给一个 bot 的技能与参考资料：网页写进去，这个 bot 的会话里就用得上。

use std::sync::Arc;

use komo_gateway::service::test_support::DEFAULT_BOT_ID;
use komo_gateway::service::test_support::harness::{FakeLlm, Gw, text_round};
use komo_kernel::durable::{Content, Message};
use reqwest::Method;
use serde_json::{Value, json};

use super::{config, fed_back, home_with, home_with_config, read_call, tools};

async fn call(gw: &Gw, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let path = format!("/v1/bots/{DEFAULT_BOT_ID}/{path}");
    let (code, text) = gw.request(method, &path, body).await;
    (code, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn upload(gw: &Gw, name: &str, bytes: Vec<u8>) -> u16 {
    reqwest::Client::new()
        .put(format!(
            "{}/v1/bots/{DEFAULT_BOT_ID}/references/{name}",
            gw.base_url()
        ))
        .bearer_auth(&gw.state().token)
        .body(bytes)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// 同名时用自己的，共用的那份关掉了也不影响；删掉就回到共用的。
#[tokio::test]
async fn a_bots_own_skill_wins_over_the_shared_one() {
    let shared = tempfile::tempdir().unwrap();
    std::fs::create_dir(shared.path().join("review")).unwrap();
    std::fs::write(
        shared.path().join("review/SKILL.md"),
        "---\nname: review\ndescription: 共用的\n---\n共用正文\n",
    )
    .unwrap();
    let home = home_with_config(
        &config(&format!("skills_off = [\"review\"]\n{}", tools("\"read\""))),
        &format!("[paths]\nskill_dirs = [\"{}\"]\n", shared.path().display()),
    );
    let llm = FakeLlm::new(vec![vec![
        read_call(1, "a", "skill://"),
        read_call(2, "b", "skill://review"),
        text_round(3, "读完了。"),
    ]]);
    let gw = home.start(Arc::clone(&llm)).await;

    let skill = json!({ "description": "自己的: 审代码", "body": "自己的正文", "create": true });
    let (code, listed) = call(&gw, Method::PUT, "skills/review", Some(skill.clone())).await;
    assert_eq!(code, 200, "{listed}");
    assert_eq!(listed["skills"][0]["description"], "自己的: 审代码");
    assert_eq!(listed["skills"][0]["body"], "自己的正文");
    let (code, _) = call(&gw, Method::PUT, "skills/review", Some(skill)).await;
    assert_eq!(code, 409, "新建不覆盖同名的");

    let session = gw.open_session().await;
    let run = gw.submit(&session, "own-skill", "审一下").await.run;
    gw.wait_terminal(&run).await;
    let results = fed_back(&llm);
    assert!(
        results[0].0.contains("skill://review — 自己的: 审代码"),
        "{results:?}"
    );
    assert!(!results[0].0.contains("共用的"), "{results:?}");
    assert!(results[1].0.contains("自己的正文"), "{results:?}");

    let (code, listed) = call(&gw, Method::DELETE, "skills/review", None).await;
    assert_eq!((code, &listed["skills"]), (200, &json!([])));
    let (code, _) = call(&gw, Method::DELETE, "skills/review", None).await;
    assert_eq!(code, 404);
    assert!(shared.path().join("review/SKILL.md").exists());
    gw.stop().await;
}

/// 会话中途传的也看得到：清单变了才补一条，系统提示不换。
#[tokio::test]
async fn references_are_listed_to_the_bot_when_they_change() {
    let home = home_with(&config(&tools("\"read\"")));
    let llm = FakeLlm::finisher("好");
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    let core = Arc::clone(gw.state().core().expect("Durable 模式"));
    let notices = |key: &'static str| {
        let (gw, session, core) = (&gw, &session, &core);
        async move {
            let run = gw.submit(session, key, "看看").await.run;
            gw.wait_terminal(&run).await;
            let branch = core.session(session.as_str()).await.unwrap().current_branch;
            let view = core.engine.context(branch, None).await.unwrap();
            view.messages
                .iter()
                .filter_map(|message| match message {
                    Message::User(user) if user.host_origin() == Some("host") => {
                        match &user.content {
                            Content::Text(text) if text.contains("参考资料") => {
                                Some(text.clone())
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        }
    };
    assert!(notices("r1").await.is_empty(), "没有资料就不提");

    assert_eq!(upload(&gw, "报价 1.md", b"100".to_vec()).await, 200);
    assert_eq!(upload(&gw, "big.bin", vec![0; 3 * 1024 * 1024]).await, 200);
    assert_eq!(upload(&gw, "..%2FSOUL.md", b"x".to_vec()).await, 400);
    let found = notices("r2").await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("- 报价 1.md（3 字节）"), "{found:?}");
    assert!(found[0].contains("- big.bin（3145728 字节）"), "{found:?}");
    assert_eq!(notices("r3").await.len(), 1, "没变不再补");

    for name in ["references/big.bin", "references/报价 1.md"] {
        let (code, _) = call(&gw, Method::DELETE, name, None).await;
        assert_eq!(code, 200);
    }
    let found = notices("r4").await;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[1].contains("一份都没有"), "{found:?}");

    let prompts = llm.requests.lock().unwrap();
    assert!(
        prompts
            .iter()
            .all(|request| request.system_prompt == prompts[0].system_prompt)
    );
    drop(prompts);
    gw.stop().await;
}

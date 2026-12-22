use komo_kernel::protocol::http::{ErrorCode, SessionSearchQuery};

use crate::chat::sessions::NewSession;
use crate::chat::submit::InputRequest;
use crate::test_support::harness::{DEFAULT_BOT_ID, FakeLlm, GatewayBuilder, Home, config_toml};
use crate::test_support::write_bot;

/// `GET /v1/session-search` 背后的 `Chats::search_sessions`：命中别的会话里的链接，给出会话 ID 与片段；
/// `memory = private` 的 Agent 的会话不出现；空关键词是 `InvalidRequest`（HTTP 映射成 400，HTTP 形态
/// 另见 gateway 的 `session_search_http_tests`）。
#[tokio::test]
async fn search_finds_a_link_in_another_session_but_not_in_a_private_agents() {
    const HELPER_ID: &str = "019a0000-0000-7000-8000-000000000002";
    let home = Home::with_config(&config_toml(""));
    write_bot(
        home.path(),
        "helper",
        HELPER_ID,
        "helper",
        "main",
        "memory = \"private\"\n",
    );
    let gateway = GatewayBuilder::new(&config_toml(""))
        .at(home.path())
        .fake_llm(FakeLlm::finisher("收到"))
        .start()
        .await;
    let core = gateway.state().core().unwrap().clone();
    let shared = core
        .create_session(NewSession::new(DEFAULT_BOT_ID))
        .await
        .unwrap();
    let private = core
        .create_session(NewSession::new(HELPER_ID))
        .await
        .unwrap();
    for (session, key) in [(&shared, "s:1"), (&private, "p:1")] {
        let accepted = core
            .submit_input(
                &session.id,
                InputRequest::new("看看 DeepSeek 那篇文章 https://mp.weixin.qq.com/s/zoS7")
                    .request_id(key),
            )
            .await
            .unwrap();
        gateway.wait_run(&accepted.run).await;
    }

    let search = || async {
        gateway
            .state()
            .chats()
            .search_sessions(SessionSearchQuery {
                q: "deepseek weixin".into(),
                limit: None,
            })
            .await
            .expect("搜得了")
    };
    let hits = search().await.hits;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].session.as_str(), shared.id.as_str());
    // 临时标题取自第一条消息，标题也算一处。
    let snippets: Vec<&str> = hits[0].snippets.iter().map(String::as_str).collect();
    assert!(
        snippets
            .iter()
            .any(|s| s.starts_with("用户：") && s.contains("mp.weixin.qq.com/s/zoS7")),
        "{snippets:?}"
    );

    // 再说一句：搜索缓存随这次提交作废，新消息也搜得到。
    let before = hits[0].matches;
    let accepted = core
        .submit_input(
            &shared.id,
            InputRequest::new("再看一遍 deepseek，还是 weixin 那篇").request_id("s:2"),
        )
        .await
        .unwrap();
    gateway.wait_run(&accepted.run).await;
    let hits = search().await.hits;
    assert_eq!(hits[0].matches, before + 1, "{hits:?}");
    assert!(
        hits[0]
            .snippets
            .iter()
            .any(|s| s.starts_with("用户：再看一遍")),
        "{hits:?}"
    );

    let blank = gateway
        .state()
        .chats()
        .search_sessions(SessionSearchQuery {
            q: " ".into(),
            limit: None,
        })
        .await
        .expect_err("空关键词不搜");
    assert_eq!(blank.code(), ErrorCode::InvalidRequest, "{blank:?}");
}

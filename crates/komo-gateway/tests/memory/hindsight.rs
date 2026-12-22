//! 记忆切到 Hindsight 之后的三个入口与一次迁移（`docs/lean.md` §5、§10 阶段 5）：recall、retain、migrate，
//! 走真 Gateway（真数据目录、真 durable.db / aux.db、真 HTTP），Hindsight 是 [`Fake`] 替身。
//!
//! | 要证明的事 | 测试 |
//! |---|---|
//! | 作用域由会话决定：操作者查全部、共享会话 personal、私有会话只有自己的 | `scopes_follow_the_session` |
//! | CLI 传 scope 被拒；`memory = off` 的会话不能用记忆 | `a_scope_in_the_request_is_refused_and_an_off_session_cannot_recall` |
//! | 手动记：长度、密钥、键、作用域 | `retain_checks_length_and_secrets_and_keys_the_text` |
//! | 没配 / 连不上：命令报错，Run 不受影响 | `without_hindsight_or_with_it_down_the_commands_fail_and_runs_do_not` |
//! | 会话空闲后窗口交给后端，幂等键 `会话:最后一个 Run` | `an_idle_session_is_handed_over_once` |
//! | 迁移：生效的与候选的，幂等键、标签、创建时间、可重跑 | `migration_sends_active_and_candidate_with_stable_keys_and_reruns_cleanly` |

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use komo_gateway::service::test_support::{Backend, BackendError, Fact, Page, Retain, Scopes};
use komo_kernel::test_support::ScriptedLlm;
use komo_kernel::types::memory::MemoryScope;
use serde_json::json;

use super::{Scripted, a_run, progress, text_round, wait_for_terminal};
use crate::harness::*;

#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub key: String,
    pub scope: MemoryScope,
    pub tags: Vec<String>,
    pub text: String,
    pub context: String,
    pub at_secs: i64,
}

/// 假的 Hindsight：记下每次调用，按开关回话。
#[derive(Default)]
pub struct Fake {
    pub down: Mutex<bool>,
    pub fail_keys_containing: Mutex<Option<String>>,
    pub recalled: Mutex<Vec<(String, Scopes, u32)>>,
    pub sent: Mutex<Vec<Sent>>,
}

#[async_trait]
impl Backend for Fake {
    fn name(&self) -> &str {
        "hindsight"
    }

    async fn recall(
        &self,
        text: &str,
        scopes: &Scopes,
        limit: u32,
    ) -> Result<Vec<Fact>, BackendError> {
        if *self.down.lock().unwrap() {
            return Err(BackendError("hindsight 连不上：测试里关掉了".into()));
        }
        self.recalled
            .lock()
            .unwrap()
            .push((text.to_owned(), scopes.clone(), limit));
        Ok(vec![Fact {
            id: "f1".into(),
            text: "jellyfin 跑在 nas 上".into(),
            scope: MemoryScope::Personal,
            score: Some(0.91),
            kind: Some("world".into()),
            at: None,
        }])
    }

    async fn retain(&self, item: &Retain<'_>) -> Result<(), BackendError> {
        if *self.down.lock().unwrap() {
            return Err(BackendError("hindsight 连不上：测试里关掉了".into()));
        }
        if let Some(needle) = self.fail_keys_containing.lock().unwrap().as_deref()
            && item.key.contains(needle)
        {
            return Err(BackendError(format!("hindsight 回了 500：{}", item.key)));
        }
        self.sent.lock().unwrap().push(Sent {
            key: item.key.clone(),
            scope: item.scope.clone(),
            tags: item.tags.clone(),
            text: item.text.to_owned(),
            context: item.context.clone(),
            at_secs: item.at.as_second(),
        });
        Ok(())
    }

    async fn list(&self, _: &str, _: u32, _: u32) -> Result<Page, BackendError> {
        Ok(Page::default())
    }
}

/// `memory_config` 加几个 Agent；`default` 是没有归属的入口（HTTP 建的会话）用的那一个。
fn config_for(default: &str) -> String {
    memory_config().replace(
        &format!("default_bot = \"{ASSISTANT_ID}\""),
        &format!("default_bot = \"{default}\""),
    )
}

fn prepare_bots(home: &std::path::Path) {
    use komo_gateway::service::test_support::write_bot;
    write_bot(home, "assistant", ASSISTANT_ID, "assistant", "main", "");
    write_bot(
        home,
        "helper",
        HELPER_ID,
        "helper",
        "main",
        "memory = \"private\"\n",
    );
    write_bot(
        home,
        "coder",
        CODER_ID,
        "coder",
        "main",
        "memory_scope = \"project:acme\"\n",
    );
    write_bot(home, "mute", MUTE_ID, "mute", "main", "memory = \"off\"\n");
}

async fn start(config: &str, fake: &Arc<Fake>, llm: ScriptedLlm) -> TestGateway {
    let home = Home::with_config(config);
    prepare_bots(home.path());
    super::gateway(config)
        .at(home.path())
        .scripted(llm)
        .memory_backend(Arc::clone(fake) as Arc<dyn Backend>)
        .start()
        .await
}

/// 起一台默认 Agent 是 `agent` 的 Gateway，跑完一个 Run，返回（Gateway，会话，Run）。
async fn with_agent(
    agent: &str,
    fake: &Arc<Fake>,
) -> (TestGateway, serde_json::Value, serde_json::Value) {
    let gateway = start(
        &config_for(agent),
        fake,
        ScriptedLlm::new(vec![vec![text_round(1, "好")]]),
    )
    .await;
    let (session, run) = a_run(&gateway, "rk-1", "你好").await;
    wait_for_terminal(&gateway, &run).await;
    (gateway, json!(session), json!(run))
}

#[tokio::test]
async fn scopes_follow_the_session() {
    // 操作者：不带 session，查全部。
    let fake = Arc::new(Fake::default());
    let gateway = start(&config_for(ASSISTANT_ID), &fake, ScriptedLlm::new(vec![])).await;
    let (status, body) = gateway
        .post_json(
            "/v1/memory/recall",
            json!({"query": "我 homelab 上跑了哪些服务", "limit": 3}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["hits"][0]["id"], "f1");
    assert_eq!(body["hits"][0]["score"], 0.91);
    let recalled = fake.recalled.lock().unwrap().clone();
    assert_eq!(recalled[0].1, Scopes::All, "操作者查全部");
    assert_eq!(recalled[0].2, 3);

    // 各种会话：放行的作用域由它的 Agent 定。共享且没写 memory_scope 的，放行列表为空（后端只查 personal）。
    for (agent, expected) in [
        (ASSISTANT_ID, Scopes::Only(vec![])),
        (
            HELPER_ID,
            Scopes::Only(vec![MemoryScope::Agent {
                agent_id: HELPER_ID.into(),
            }]),
        ),
        (
            CODER_ID,
            Scopes::Only(vec![
                MemoryScope::Project {
                    project_id: "acme".into(),
                },
                MemoryScope::Personal,
            ]),
        ),
    ] {
        let fake = Arc::new(Fake::default());
        let (gateway, session, run) = with_agent(agent, &fake).await;
        let (status, body) = gateway
            .post_json(
                "/v1/memory/recall",
                json!({"query": agent, "session": session, "run": run}),
            )
            .await;
        assert_eq!(status, 200, "{agent}：{body}");
        let recalled = fake.recalled.lock().unwrap().clone();
        assert_eq!(recalled.len(), 1, "{agent}");
        assert_eq!(
            (&recalled[0].0[..], &recalled[0].1),
            (agent, &expected),
            "{agent}"
        );
    }
}

/// 网页上"按这个 bot 搜"（`docs/lean.md` §9.7）：操作者给 `agent`，放行的作用域就是这个 bot 在 Run 里召回时的那些。
#[tokio::test]
async fn an_operator_can_search_as_one_bot_and_sees_only_its_scopes() {
    let fake = Arc::new(Fake::default());
    let gateway = start(&config_for(ASSISTANT_ID), &fake, ScriptedLlm::new(vec![])).await;
    for (agent, expected) in [
        (ASSISTANT_ID, Scopes::Only(vec![])),
        (
            HELPER_ID,
            Scopes::Only(vec![MemoryScope::Agent {
                agent_id: HELPER_ID.into(),
            }]),
        ),
    ] {
        let (status, body) = gateway
            .post_json("/v1/memory/recall", json!({"query": agent, "agent": agent}))
            .await;
        assert_eq!(status, 200, "{agent}：{body}");
        let recalled = fake.recalled.lock().unwrap().clone();
        let last = recalled.last().expect("召回过");
        assert_eq!((&last.0[..], &last.1), (agent, &expected), "{agent}");
    }
    let before = fake.recalled.lock().unwrap().len();
    // 没有这个 bot、记忆关着的 bot、又带了 session：都拒绝，不去问后端。
    for body in [
        json!({"query": "q", "agent": "ghost"}),
        json!({"query": "q", "agent": MUTE_ID}),
        json!({"query": "q", "agent": HELPER_ID, "session": "s", "run": "r"}),
    ] {
        let (status, body) = gateway.post_json("/v1/memory/recall", body).await;
        assert_eq!(status, 400, "{body}");
    }
    assert_eq!(fake.recalled.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_scope_in_the_request_is_refused_and_an_off_session_cannot_recall() {
    let fake = Arc::new(Fake::default());
    let (gateway, session, run) = with_agent(MUTE_ID, &fake).await;

    for path in ["/v1/memory/recall", "/v1/memory/retain"] {
        let body = if path.ends_with("recall") {
            json!({"query": "q", "scope": "agent:helper"})
        } else {
            json!({"text": "x", "scope": "personal"})
        };
        let (status, _) = gateway.post_json(path, body).await;
        assert!(
            (400..500).contains(&status),
            "{path}：多给一个 scope 字段要被拒，收到 {status}"
        );
    }
    assert!(fake.recalled.lock().unwrap().is_empty());

    let (status, body) = gateway
        .post_json(
            "/v1/memory/recall",
            json!({"query": "q", "session": session, "run": run}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("memory = off"),
        "{body}"
    );
    let (status, body) = gateway
        .post_json(
            "/v1/memory/retain",
            json!({"text": "x", "session": session, "run": run}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    // session 与 run 要么都给、要么都不给。
    let (status, _) = gateway
        .post_json(
            "/v1/memory/recall",
            json!({"query": "q", "session": session}),
        )
        .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn retain_checks_length_and_secrets_and_keys_the_text() {
    let fake = Arc::new(Fake::default());
    let gateway = start(
        &config_for(ASSISTANT_ID),
        &fake,
        ScriptedLlm::new(vec![vec![text_round(1, "好")]]),
    )
    .await;

    let (status, body) = gateway
        .post_json("/v1/memory/retain", json!({"text": "  客厅空调设 26 度  "}))
        .await;
    assert_eq!(status, 200, "{body}");
    let key = body["key"].as_str().unwrap().to_owned();
    assert!(key.starts_with("manual:cli:"), "{key}");
    // 同一段话再记，键相同（后端按它覆盖）。
    let (_, again) = gateway
        .post_json("/v1/memory/retain", json!({"text": "客厅空调设 26 度"}))
        .await;
    assert_eq!(again["key"], key);
    {
        let sent = fake.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].scope, MemoryScope::Personal);
        assert_eq!(sent[0].text, "客厅空调设 26 度", "首尾空白去掉");
        assert!(sent[0].context.contains("操作者"), "{}", sent[0].context);
    }

    let (status, body) = gateway
        .post_json("/v1/memory/retain", json!({"text": "x".repeat(2001)}))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"].as_str().unwrap().contains("2000"),
        "{body}"
    );
    let (status, body) = gateway
        .post_json(
            "/v1/memory/retain",
            json!({"text": "token 是 sk-abcdef0123456789"}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["message"], "看起来含密钥，去掉后再记");
    let (status, _) = gateway
        .post_json("/v1/memory/retain", json!({"text": "   "}))
        .await;
    assert_eq!(status, 400);
    assert_eq!(fake.sent.lock().unwrap().len(), 2, "被拒的没交出去");

    // 在 Run 里记：带会话与 Run，键里是这个 Run，context 写明是 Agent 主动记的。
    let (session, run) = a_run(&gateway, "rk-r", "你好").await;
    wait_for_terminal(&gateway, &run).await;
    let (status, body) = gateway
        .post_json(
            "/v1/memory/retain",
            json!({"text": "发布工单都选 saas", "session": session, "run": run}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["key"]
            .as_str()
            .unwrap()
            .starts_with(&format!("manual:{run}:")),
        "{body}"
    );
    let sent = fake.sent.lock().unwrap().clone();
    assert!(
        sent[2].context.contains(&format!("Run {run}")),
        "{}",
        sent[2].context
    );
}

#[tokio::test]
async fn without_hindsight_or_with_it_down_the_commands_fail_and_runs_do_not() {
    // 没配记忆服务：命令报「没配记忆服务」，Run 照常跑。
    let gateway = super::gateway(&config_for(ASSISTANT_ID))
        .scripted(ScriptedLlm::new(vec![vec![text_round(1, "好")]]))
        .start()
        .await;
    let (status, body) = gateway
        .post_json("/v1/memory/recall", json!({"query": "q"}))
        .await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["error"]["code"], "memory_unavailable");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("没配记忆服务"),
        "{body}"
    );
    let (_, run) = a_run(&gateway, "rk-1", "你好").await;
    wait_for_terminal(&gateway, &run).await;
    let (status, list) = gateway.get_json("/v1/memory-provider").await;
    assert_eq!(status, 200, "{list}");
    assert!(list["provider"].is_null());

    // 配了但连不上：命令报「连不上」，Run 不受影响。
    let fake = Arc::new(Fake::default());
    *fake.down.lock().unwrap() = true;
    let gateway = start(
        &config_for(ASSISTANT_ID),
        &fake,
        ScriptedLlm::new(vec![vec![text_round(1, "好")]]),
    )
    .await;
    let (status, body) = gateway
        .post_json("/v1/memory/recall", json!({"query": "q"}))
        .await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["error"]["code"], "memory_unavailable");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("连不上"),
        "{body}"
    );
    let (_, run) = a_run(&gateway, "rk-2", "你好").await;
    let record = gateway.wait_run(&run).await;
    assert!(
        format!("{record:?}").contains("Done"),
        "Run 照常结束：{record:?}"
    );
}

#[tokio::test]
async fn an_idle_session_is_handed_over_once() {
    let fake = Arc::new(Fake::default());
    let gateway = start(
        &config_for(ASSISTANT_ID),
        &fake,
        ScriptedLlm::new(vec![vec![text_round(1, "记住了。")]]),
    )
    .await;
    let (session, run) = a_run(&gateway, "rk-1", "客厅空调我一直设 26 度").await;
    wait_for_terminal(&gateway, &run).await;
    past_extract_idle().await;

    let pump = || async {
        let state = gateway.state();
        let backend = state.memories().service.backend().expect("注入了后端");
        state
            .memories()
            .service
            .retainer()
            .process_pending(backend, jiff::SignedDuration::from_secs(1), 8)
            .await
            .unwrap()
    };
    let report = pump().await;
    assert_eq!(report.retained, 1, "{report:?}");
    let sent = fake.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].key, format!("{session}:{run}"));
    assert_eq!(sent[0].scope, MemoryScope::Personal);
    assert!(
        sent[0].text.contains("[用户] 客厅空调我一直设 26 度"),
        "{}",
        sent[0].text
    );
    assert!(sent[0].text.contains("[助手] 记住了。"), "{}", sent[0].text);

    // 游标走到了 done：下一拍没有可领的。
    let record = progress(&gateway, &run).await;
    assert_eq!(record.work, komo_kernel::types::memory::MemoryWork::Done);
    assert!(pump().await.is_quiet());
    assert_eq!(fake.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn migration_sends_active_and_candidate_with_stable_keys_and_reruns_cleanly() {
    use komo_store::{LegacyMemory, seed_legacy_memory};

    let fake = Arc::new(Fake::default());
    let gateway = start(&config_for(ASSISTANT_ID), &fake, ScriptedLlm::new(vec![])).await;
    let db = gateway.state().db.clone();
    let at = |secs| jiff::Timestamp::from_second(secs).unwrap();
    let row = |id: &str, state: &str, scope: MemoryScope, secs: i64| LegacyMemory {
        id: id.into(),
        revision: 3,
        content: format!("{id} 的正文"),
        kind: "preference".into(),
        scope,
        state: state.into(),
        provenance: "user_statement".into(),
        confirmation: "user_confirmed".into(),
        application: Some("convention".into()),
        applies_when: Some("创建发布工单时".into()),
        belongs_to: Some("g-1".into()),
        created_at: at(secs),
    };
    for memory in [
        row("m-active", "active", MemoryScope::Personal, 1_000),
        row(
            "m-cand",
            "candidate",
            MemoryScope::Agent {
                agent_id: "helper".into(),
            },
            2_000,
        ),
        row("m-gone", "forgotten", MemoryScope::Personal, 3_000),
        row("m-old", "superseded", MemoryScope::Personal, 4_000),
        row("m-arch", "archived", MemoryScope::Personal, 5_000),
    ] {
        seed_legacy_memory(&db, &memory).await.unwrap();
    }

    let (status, body) = gateway
        .post_json("/v1/memory/migrate", json!({"dry_run": true}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (body["total"].as_u64(), body["sent"].as_u64()),
        (Some(2), Some(0))
    );
    assert!(fake.sent.lock().unwrap().is_empty(), "dry-run 不交");

    // 第一次：有一条交不过去。
    *fake.fail_keys_containing.lock().unwrap() = Some("m-cand".into());
    let (_, body) = gateway.post_json("/v1/memory/migrate", json!({})).await;
    assert_eq!(
        (
            body["total"].as_u64(),
            body["sent"].as_u64(),
            body["failed"].as_u64()
        ),
        (Some(2), Some(1), Some(1)),
        "{body}"
    );
    assert!(body["first_error"].as_str().unwrap().contains("m-cand"));

    // 再跑：失败的补上，成功的是同一个键（后端覆盖，不会存两份）。
    *fake.fail_keys_containing.lock().unwrap() = None;
    let (_, body) = gateway.post_json("/v1/memory/migrate", json!({})).await;
    assert_eq!(
        (body["sent"].as_u64(), body["failed"].as_u64()),
        (Some(2), Some(0)),
        "{body}"
    );

    let sent = fake.sent.lock().unwrap().clone();
    let active: Vec<&Sent> = sent
        .iter()
        .filter(|s| s.key == "builtin:m-active@3")
        .collect();
    assert_eq!(active.len(), 2, "重跑同一个键交了第二遍：{sent:?}");
    let first = active[0];
    assert_eq!(first.scope, MemoryScope::Personal);
    assert_eq!(first.tags, vec!["origin:builtin".to_owned()]);
    assert_eq!(first.text, "m-active 的正文");
    assert_eq!(first.at_secs, 1_000, "timestamp 用创建时间");
    assert!(
        first.context.contains("适用条件：创建发布工单时"),
        "{}",
        first.context
    );
    let cand = sent.iter().find(|s| s.key == "builtin:m-cand@3").unwrap();
    assert_eq!(
        cand.scope,
        MemoryScope::Agent {
            agent_id: "helper".into()
        }
    );
    assert!(
        !sent.iter().any(|s| s.key.contains("m-gone")
            || s.key.contains("m-old")
            || s.key.contains("m-arch"))
    );
}

#[tokio::test]
async fn retain_preserves_admission_scope_after_reload() {
    for (id, dir, expected) in [
        (MUTE_ID, "mute", None),
        (
            HELPER_ID,
            "helper",
            Some(MemoryScope::Agent {
                agent_id: HELPER_ID.into(),
            }),
        ),
        (
            CODER_ID,
            "coder",
            Some(MemoryScope::Project {
                project_id: "acme".into(),
            }),
        ),
    ] {
        let fake = Arc::new(Fake::default());
        let config = config_for(id);
        let home = Home::with_config(&config);
        prepare_bots(home.path());
        let gateway = super::gateway(&config)
            .at(home.path())
            .scripted(ScriptedLlm::new(vec![vec![text_round(1, "好")]]))
            .memory_backend(fake.clone())
            .start()
            .await;
        let (_, run) = a_run(&gateway, "a", "你好").await;
        wait_for_terminal(&gateway, &run).await;
        komo_gateway::service::test_support::write_bot(home.path(), dir, id, dir, "main", "");
        gateway.reload().await;
        gateway
            .state()
            .memories()
            .service
            .retainer()
            .process_pending(&*fake, jiff::SignedDuration::ZERO, 8)
            .await
            .unwrap();
        assert_eq!(
            fake.sent
                .lock()
                .unwrap()
                .iter()
                .map(|s| s.scope.clone())
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn retain_rotates_past_failed_sessions_and_backs_off() {
    let fake = Arc::new(Fake::default());
    let gateway = start(
        &config_for(ASSISTANT_ID),
        &fake,
        ScriptedLlm::new((0..9).map(|_| vec![text_round(1, "好")]).collect()),
    )
    .await;
    for n in 0..9 {
        let (_, run) = a_run(&gateway, &format!("r{n}"), "你好").await;
        wait_for_terminal(&gateway, &run).await;
    }
    let pump = || {
        gateway
            .state()
            .memories()
            .service
            .retainer()
            .process_pending(&*fake, jiff::SignedDuration::ZERO, 8)
    };
    *fake.down.lock().unwrap() = true;
    assert_eq!(pump().await.unwrap().failed, 8);
    *fake.down.lock().unwrap() = false;
    assert_eq!(pump().await.unwrap().retained, 1);
    assert!(pump().await.unwrap().is_quiet());
}

#[tokio::test]
async fn retain_resumes_pending_suffix_after_restart() {
    let fake = Arc::new(Fake::default());
    let config = config_for(HELPER_ID);
    let home = Home::with_config(&config);
    prepare_bots(home.path());
    let mut gateway = super::gateway(&config)
        .at(home.path())
        .scripted(ScriptedLlm::new(
            (0..3).map(|_| vec![text_round(1, "好")]).collect(),
        ))
        .memory_backend(fake.clone())
        .start()
        .await;
    let (session, run) = a_run(&gateway, "one", "第一条").await;
    wait_for_terminal(&gateway, &run).await;
    for (key, text) in [("two", "第二条"), ("three", "第三条")] {
        let report = gateway
            .state()
            .memories()
            .service
            .retainer()
            .process_pending(&*fake, jiff::SignedDuration::ZERO, 8)
            .await
            .unwrap();
        assert_eq!(report.retained, 1);
        let run = super::run_in(&gateway, &session, key, text).await;
        wait_for_terminal(&gateway, &run).await;
    }
    komo_gateway::service::test_support::write_bot(
        home.path(),
        "helper",
        HELPER_ID,
        "helper",
        "main",
        "",
    );
    gateway.restart_with(&config).await;
    let report = gateway
        .state()
        .memories()
        .service
        .retainer()
        .process_pending(&*fake, jiff::SignedDuration::ZERO, 8)
        .await
        .unwrap();
    assert_eq!(report.retained, 1);
    let sent = fake.sent.lock().unwrap();
    assert_eq!(sent.len(), 3);
    assert!(sent[2].text.contains("第三条"));
    assert!(!sent[2].text.contains("第二条"));
    assert_eq!(
        sent[2].scope,
        MemoryScope::Agent {
            agent_id: HELPER_ID.into()
        }
    );
}

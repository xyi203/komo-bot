//! `context` 工具底下的几个操作（`docs/lean.md` §4.7）：看当前上下文、登记 `drop` / `replace`、工作记忆。
//! 只登记，下一圈 `prepare` 才采用（采用、重启、退回的用例在 `komo-runtime` 的
//! `harness/tests/context_edit.rs`）；这里验的是入口：条目清单的形状与保护标记，合法的登记、
//! 不合法的当场拒绝并说清原因。

use std::sync::Arc;

use komo_kernel::types::status::RunState;
use serde_json::{Value, json};

use crate::harness::{FakeLlm, Home, call_round, config_toml, outcome, text_round};

fn first_of<'a>(entries: &'a [Value], kind: &str) -> &'a Value {
    entries
        .iter()
        .find(|entry| entry["kind"] == kind)
        .unwrap_or_else(|| panic!("没有 {kind}：{entries:?}"))
}

#[tokio::test]
async fn context_show_lists_entries_and_edits_are_validated_before_they_are_registered() {
    let home = Home::with_config(&config_toml(""));
    std::fs::create_dir_all(home.workspace()).expect("工作目录");
    for n in 1..=3 {
        std::fs::write(
            home.workspace().join(format!("f{n}.txt")),
            format!("文件 {n}\n").repeat(200),
        )
        .expect("写文件");
    }
    let read = |n: u32| json!({ "path": format!("f{n}.txt") });
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "pc-r1", "read", read(1)),
        call_round(2, "pc-r2", "read", read(2)),
        call_round(3, "pc-r3", "read", read(3)),
        text_round(4, "读完了"),
    ]]);
    let gw = home.start(Arc::clone(&llm)).await;
    let session = gw.open_session().await;
    let run = gw.submit(&session, "ctx-1", "把三个文件读一遍").await.run;
    let detail = gw.wait_terminal(&run).await;
    assert_eq!(detail.summary.state, RunState::Completed, "{detail:?}");

    let core = gw.state().core().unwrap();
    let listing = async |session: &str| outcome(core.context_listing(session).await);
    let (code, listed) = listing(session.as_str()).await;
    assert_eq!(code, 200, "{listed}");
    let entries = listed["entries"].as_array().expect("条目清单").clone();
    assert!(listed["total_tokens"].as_u64().unwrap() > 0, "{listed}");
    assert_eq!(entries[0]["kind"], "user");
    assert_eq!(entries[0]["protected"], true, "首条输入不能动");
    assert_eq!(
        entries.last().unwrap()["protected"],
        true,
        "最近两轮不能动：{entries:?}"
    );

    // 第一轮：assistant（调用）+ tool 结果；它们不在最近两轮里。
    let call = first_of(&entries, "assistant");
    let result = first_of(&entries, "tool_result");
    let (call_id, result_id) = (call["id"].as_u64().unwrap(), result["id"].as_u64().unwrap());
    assert_ne!(call["protected"], true, "{call}");
    let post = async |body: Value| {
        let edit = serde_json::from_value(body).unwrap();
        let (code, body) = outcome(core.register_context_edit(session.as_str(), edit).await);
        (code, body.to_string())
    };

    // 调用与结果必须一起处理。
    let (code, body) = post(json!({ "op": "drop", "from": call_id, "to": call_id })).await;
    assert_eq!(code, 400, "{body}");
    assert!(body.contains("必须一起处理"), "{body}");

    // 不存在的编号。
    let (code, body) = post(json!({ "op": "drop", "from": 999_999, "to": 999_999 })).await;
    assert_eq!(code, 400, "{body}");
    assert!(body.contains("不在你现在的上下文里"), "{body}");

    // replace 要摘要正文。
    let (code, body) =
        post(json!({ "op": "replace", "summary": "  ", "from": call_id, "to": result_id })).await;
    assert_eq!(code, 400, "{body}");
    assert!(body.contains("replace 需要摘要正文"), "{body}");

    // 最近两轮不能动：范围里含最后一条 assistant 的回答。
    let last = entries.last().unwrap()["id"].as_u64().unwrap();
    let (code, body) = post(json!({ "op": "drop", "from": result_id, "to": last })).await;
    assert_eq!(code, 400, "{body}");
    assert!(
        body.contains("最近 2 轮") || body.contains("不能动"),
        "{body}"
    );

    // 合法的：整轮删掉，登记成功，回执写明下一轮生效。
    let (code, body) = post(json!({ "op": "drop", "from": call_id, "to": result_id })).await;
    assert_eq!(code, 200, "{body}");
    let ok: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ok["id"], 1);
    assert!(ok["saved_tokens"].as_u64().unwrap() > 0, "{ok}");
    assert!(
        ok["message"].as_str().unwrap().contains("下一轮生效"),
        "{ok}"
    );

    // 只是登记：现在的清单还是原样，条目没少。
    let (_, after) = listing(session.as_str()).await;
    assert_eq!(after["entries"].as_array().unwrap().len(), entries.len());

    // 不存在的会话。
    let (code, _) = listing("no-such-session").await;
    assert_eq!(code, 404);
    gw.stop().await;
}

#[tokio::test]
async fn working_memory_accepts_only_the_current_run_and_stays_in_its_session() {
    let home = Home::with_config(&config_toml(""));
    std::fs::create_dir_all(home.workspace()).unwrap();
    let gate = home.workspace().join("release");
    let command = format!(
        "for i in {{1..100}}; do test -e '{}' && break; sleep 0.05; done",
        gate.display()
    );
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "pc-gate", "bash", json!({"command": command})),
        text_round(2, "ok"),
    ]]);
    let gw = home.start(llm).await;
    let session = gw.open_session().await;
    let other = gw.open_session().await;
    let run = gw.submit(&session, "work-1", "start").await.run;
    let core = gw.state().core().unwrap();
    let write = async || {
        let request = json!({
            "caller": {"session": session, "run": run},
            "op": "write",
            "memory": {"goal": "task-A", "next": "verify"}
        });
        core.update_working(serde_json::from_value(request).unwrap())
            .await
    };
    let written = write().await;
    std::fs::write(gate, "").unwrap();
    written.unwrap();
    gw.wait_terminal(&run).await;
    let kept = core.working(session.as_str()).await.unwrap();
    assert_eq!(kept.unwrap().goal, "task-A");
    assert!(core.working(other.as_str()).await.unwrap().is_none());
    assert_eq!(outcome(write().await).0, 400, "那一轮已经结束");
    gw.stop().await;
}

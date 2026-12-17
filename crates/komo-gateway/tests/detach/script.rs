//! 到点让出的 codemode 脚本（`docs/codemode.md` §8，codemode 第二批）在真 Gateway 上：跑过
//! `timeout_s` 不被杀，这次调用带着已有输出和「已转后台 #短号」结束，JS 接着跑完，结束时以
//! `[后台脚本 #短号 …]` 唤醒会话（请求键 `monitor-end:{id}`）；`komo monitor stop` 停得掉；
//! `komo monitor wait` 同一轮拿结果、拿到之后不再唤醒；重启时交回已执行的子调用清单。

use std::time::{Duration, Instant};

use komo_gateway::service::test_support::driver_stream::{
    open_session, submissions_keyed, wait_keyed,
};
use komo_runtime::durable::harness::orchestration::monitor::MonitorState;

use super::DetachLlm;
use super::durable::{assert_stopped, ended_reason, handle_of, registry, start, timed_say};

fn script(code: &str, timeout_s: u64) -> String {
    format!(
        "脚本：{}",
        serde_json::json!({ "description": "慢脚本", "code": code, "timeout_s": timeout_s })
    )
}

/// 跑过 `timeout_s` 的脚本：立刻返回「已转后台」与让出前的输出；JS 接着跑完，唤醒里是让出之后的
/// 输出（含最终 `text()`）；登记 `script` 为真、结束于 `exit`。
#[tokio::test]
async fn a_slow_script_yields_and_its_final_output_wakes_the_session() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let code = "text('让出前');\nconst r = await $`sleep 3; echo 命令跑完`;\ntext('最终：' + r.text.trim());";
    let (reply, took) = timed_say(&gateway, &session, "run", &script(code, 1)).await;
    assert!(reply.contains("[脚本到点 1s，已转后台 #"), "{reply}");
    assert!(reply.contains("让出前"), "{reply}");
    assert!(reply.contains("别改它正在写的文件"), "{reply}");
    assert!(took < Duration::from_millis(2800), "没等脚本跑完：{took:?}");
    let id = handle_of(&reply);

    wait_keyed(&gateway, "monitor-end:", Duration::from_secs(20)).await;
    let ends = llm.handbacks();
    assert_eq!(ends.len(), 1, "{ends:#?}");
    let end = &ends[0];
    assert!(
        end.starts_with(&format!("[后台脚本 #{id}「慢脚本」结束]")),
        "{end}"
    );
    assert!(end.contains("最终：命令跑完"), "{end}");
    assert!(!end.contains("让出前"), "让出前的输出已经给过：{end}");
    let records = registry(&gateway).await;
    assert!(records[0].script && records[0].is_detached(), "{records:?}");
    assert_eq!(ended_reason(&records[0]), Some("exit"), "{records:?}");
    gateway.stop().await;
}

/// 操作者 `komo monitor stop`：脚本与在跑的命令一起停下，登记 `stopped`，交回一条「已停」。
#[tokio::test]
async fn stopping_a_yielded_script_stops_its_running_command() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let marker = gateway.home.join("script-still-running");
    let code = format!(
        "await $`while true; do touch {}; sleep 0.2; done`;\ntext('不该到这');",
        marker.display()
    );
    let (reply, _) = timed_say(&gateway, &session, "run", &script(&code, 1)).await;
    let id = handle_of(&reply);
    let (status, body) = gateway
        .post(&format!("/v1/monitors/{id}/stop"), serde_json::json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_stopped(&marker).await;
    let records = registry(&gateway).await;
    assert_eq!(ended_reason(&records[0]), Some("stopped"), "{records:?}");
    wait_keyed(&gateway, "monitor-end:", Duration::from_secs(20)).await;
    assert_eq!(submissions_keyed(&gateway, "monitor-end:").await.len(), 1);
    assert!(
        llm.handbacks()
            .iter()
            .all(|text| !text.contains("不该到这")),
        "{:?}",
        llm.handbacks()
    );
    gateway.stop().await;
}

/// `komo monitor wait`：没跑完时说还在跑；跑完当场拿到正文，之后不再作为消息唤醒（登记 `waited`）。
/// 对话会话里要等的秒数超过 9 秒时封顶。
#[tokio::test]
async fn waiting_on_a_yielded_script_takes_its_result_in_place() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let code = "await $`sleep 3`;\ntext('等到的结果');";
    let (reply, _) = timed_say(&gateway, &session, "run", &script(code, 1)).await;
    let id = handle_of(&reply);

    let (status, body) = gateway
        .post(
            &format!("/v1/monitors/{id}/wait"),
            serde_json::json!({ "timeoutSecs": 0 }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("还在跑"), "{body}");

    let started = Instant::now();
    let (status, body) = gateway
        .post(
            &format!("/v1/monitors/{id}/wait"),
            serde_json::json!({ "timeoutSecs": 60 }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "对话会话里封顶 9 秒"
    );
    let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
    let text = reply["text"].as_str().unwrap();
    assert!(
        text.contains(&format!("[后台脚本 #{id}「慢脚本」结束]")),
        "{text}"
    );
    assert!(text.contains("等到的结果"), "{text}");
    assert!(text.contains("不会再作为消息交回"), "{text}");
    assert!(!text.contains("这是系统消息"), "{text}");

    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(llm.handbacks().is_empty(), "{:?}", llm.handbacks());
    assert!(submissions_keyed(&gateway, "monitor-end:").await.is_empty());
    let records = registry(&gateway).await;
    assert_eq!(ended_reason(&records[0]), Some("waited"), "{records:?}");

    // 晚到的 wait 也拿得到（注明当时的处理）。
    let (_, body) = gateway
        .post(&format!("/v1/monitors/{id}/wait"), serde_json::json!({}))
        .await;
    assert!(body.contains("等到的结果"), "{body}");
    gateway.stop().await;
}

/// 重启：转后台的脚本 JS 没法续跑，下一代对账交回「中断」与已执行的子调用清单。
#[tokio::test]
async fn a_restart_reports_a_yielded_script_with_its_executed_calls() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let code = "await $`echo 第一步`;\nawait $`for i in $(seq 60); do sleep 0.5; done`;\ntext('不该到这');";
    let (reply, _) = timed_say(&gateway, &session, "run", &script(code, 1)).await;
    let id = handle_of(&reply);
    gateway.stop().await;

    let mut second = start(&llm, 30, Some(&gateway.home)).await;
    wait_keyed(&second, "monitor-end:", Duration::from_secs(20)).await;
    let ends = llm.handbacks();
    assert_eq!(ends.len(), 1, "{ends:#?}");
    let end = &ends[0];
    assert!(
        end.starts_with(&format!("[后台脚本 #{id}「慢脚本」中断]")),
        "{end}"
    );
    assert!(end.contains("JS 不会续跑"), "{end}");
    assert!(
        end.contains("c1") && end.contains("bash"),
        "列出已执行的子调用：{end}"
    );
    let records = registry(&second).await;
    assert!(
        matches!(records[0].state, MonitorState::Ended { .. }),
        "{records:?}"
    );
    second.stop().await;
}

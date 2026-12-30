//! 到点让出的 codemode 脚本（`docs/codemode.md` §8，codemode 第二批）在真 Gateway 上：跑过
//! `timeout_s` 不被杀，这次调用带着已有输出和「已转后台 #短号」结束，JS 接着跑完，结束时以
//! `[后台脚本 #短号 …]` 唤醒会话（请求键 `monitor-end:{id}`）；`task.stop` 停得掉；
//! `task.wait` 同一轮拿结果、拿到之后不再唤醒；重启时交回已执行的子调用清单。

use std::time::{Duration, Instant};

use komo_gateway::service::test_support::driver_stream::{
    open_session, reply_of, submissions_keyed, submit, wait_keyed,
};
use komo_runtime::durable::harness::orchestration::jobs::JobState;

use super::DetachLlm;
use super::durable::{
    assert_stopped, ended_reason, entries_text, handle_of, interject, registry, start, timed_say,
    wait_running,
};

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

    // 命令等到测试放行才结束，所以拿到回执就说明没等脚本跑完，不用卡秒数。
    let release = gateway.home.join("release-script");
    let code = format!(
        "text('让出前');\nconst r = await $`while [ ! -e {} ]; do sleep 0.1; done; echo 命令跑完`;\ntext('最终：' + r.text.trim());",
        release.display()
    );
    let (reply, _) = timed_say(&gateway, &session, "run", &script(&code, 1)).await;
    assert!(reply.contains("[脚本到点 1s，已转后台 #"), "{reply}");
    assert!(reply.contains("让出前"), "{reply}");
    assert!(reply.contains("别改它正在写的文件"), "{reply}");
    let id = handle_of(&reply);
    std::fs::write(&release, "").expect("放行脚本");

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
    assert!(records[0].script && records[0].detached, "{records:?}");
    assert_eq!(ended_reason(&records[0]), Some("exit"), "{records:?}");
    gateway.stop().await;
}

/// 用户插话：离 `timeout_s` 还远，在跑的脚本也转后台，宿主先回这句话；脚本接着跑完，结果照常交回。
#[tokio::test]
async fn an_interjection_moves_a_running_script_to_the_background() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let release = gateway.home.join("release-script");
    let code = format!(
        "text('让出前');\nconst r = await $`while [ ! -e {} ]; do sleep 0.1; done; echo 命令跑完`;\ntext('最终：' + r.text.trim());",
        release.display()
    );
    let host = submit(&gateway, &session, "host", &script(&code, 600)).await;
    wait_running(&gateway, host.conversation, "codemode").await;
    interject(&gateway, &session).await;

    // 脚本要等测试放行才跑完，所以宿主收得了尾就说明没等它。
    tokio::time::timeout(Duration::from_secs(20), reply_of(&gateway, &host.run))
        .await
        .expect("插话还在等脚本跑完");
    let text = entries_text(&gateway, host.conversation).await;
    assert!(text.contains("[用户插话了，"), "回执说清是插话：{text}");
    assert!(!text.contains("[脚本到点"), "没到时限：{text}");
    assert!(text.contains("让出前"), "已有输出也给了：{text}");
    assert!(llm.handbacks().is_empty(), "{:?}", llm.handbacks());
    std::fs::write(&release, "").expect("放行脚本");

    wait_keyed(&gateway, "monitor-end:", Duration::from_secs(20)).await;
    let ends = llm.handbacks();
    assert_eq!(ends.len(), 1, "{ends:#?}");
    assert!(ends[0].contains("最终：命令跑完"), "{}", ends[0]);
    let records = registry(&gateway).await;
    assert_eq!(ended_reason(&records[0]), Some("exit"), "{records:?}");
    gateway.stop().await;
}

/// 插话时几秒内就能跑完的脚本照常跑完，不转后台。
#[tokio::test]
async fn an_interjection_leaves_a_short_script_in_the_foreground() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let code = "await $`sleep 1`;\ntext('短脚本跑完');";
    let host = submit(&gateway, &session, "host", &script(code, 600)).await;
    wait_running(&gateway, host.conversation, "codemode").await;
    interject(&gateway, &session).await;

    let _ = reply_of(&gateway, &host.run).await;
    let text = entries_text(&gateway, host.conversation).await;
    assert!(text.contains("短脚本跑完"), "{text}");
    assert!(registry(&gateway).await.is_empty(), "不该转后台");
    gateway.stop().await;
}

/// 操作者 `task.stop`：脚本与在跑的命令一起停下，登记 `stopped`，交回一条「已停」。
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
        .post(&format!("/v1/bg/{id}/stop"), serde_json::json!({}))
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

/// `task.wait`：没跑完时说还在跑；跑完当场拿到正文，之后不再作为消息唤醒（登记 `waited`）。
/// 对话会话里要等的秒数超过 9 秒时封顶。
#[tokio::test]
async fn waiting_on_a_yielded_script_takes_its_result_in_place() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;

    let code = "await $`sleep 3`;\ntext('等到的结果');";
    let (reply, _) = timed_say(&gateway, &session, "run", &script(code, 1)).await;
    let id = handle_of(&reply);

    let wait = async |timeout_secs| {
        let request =
            serde_json::from_value(serde_json::json!({ "timeoutSecs": timeout_secs })).unwrap();
        let jobs = gateway.state().jobs();
        jobs.wait(&id, request).await.unwrap().text
    };
    let text = wait(Some(0)).await;
    assert!(text.contains("还在跑"), "{text}");

    let started = Instant::now();
    let text = wait(Some(60)).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "对话会话里封顶 9 秒"
    );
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
    let text = wait(None).await;
    assert!(text.contains("等到的结果"), "{text}");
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
        matches!(records[0].state, JobState::Ended { .. }),
        "{records:?}"
    );
    second.stop().await;
}

/// `store` / `load`（`docs/codemode.md` §7）：跨调用保存；失败的脚本不提交；让出的脚本跑完才提交，
/// 让出那一刻还看不到；别的会话看不到。
#[tokio::test]
async fn store_persists_across_calls_and_commits_only_scripts_that_end_well() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;
    let say = |code: &str, timeout_s: u64| script(code, timeout_s);

    let (reply, _) = timed_say(
        &gateway,
        &session,
        "s1",
        &say("store('n', 1); text('存了')", 30),
    )
    .await;
    assert!(reply.contains("存了"), "{reply}");
    let (reply, _) = timed_say(
        &gateway,
        &session,
        "s2",
        &say("store('n', 99); throw new Error('坏了')", 30),
    )
    .await;
    assert!(reply.contains("坏了"), "{reply}");
    let (reply, _) = timed_say(&gateway, &session, "s3", &say("text('n=' + load('n'))", 30)).await;
    assert!(reply.contains("n=1"), "失败的脚本不提交：{reply}");

    let release = gateway.home.join("release-script");
    let slow = format!(
        "store('y', '让出前写的');\nawait $`while [ ! -e {} ]; do sleep 0.1; done`;\nstore('y', '跑完写的');\ntext('完了');",
        release.display()
    );
    let (reply, _) = timed_say(&gateway, &session, "s4", &say(&slow, 1)).await;
    assert!(reply.contains("已转后台 #"), "{reply}");
    let (reply, _) = timed_say(&gateway, &session, "s5", &say("text('y=' + load('y'))", 30)).await;
    assert!(
        reply.contains("y=undefined"),
        "让出的脚本还没跑完，不提交：{reply}"
    );
    std::fs::write(&release, "").expect("放行脚本");
    wait_keyed(&gateway, "monitor-end:", Duration::from_secs(20)).await;
    let (reply, _) = timed_say(&gateway, &session, "s6", &say("text('y=' + load('y'))", 30)).await;
    assert!(reply.contains("y=跑完写的"), "{reply}");

    let other = open_session(&gateway).await;
    let (reply, _) = timed_say(&gateway, &other, "o1", &say("text('n=' + load('n'))", 30)).await;
    assert!(reply.contains("n=undefined"), "别的会话看不到：{reply}");
    gateway.stop().await;
}

/// 重启：已提交的 store 还在；被重启打断的让出脚本一个写入都不提交。打断的脚本带一个在跑的子调用，
/// 同一会话下一轮照常跑完（以前会卡在「nested call document … does not exist」，52893c22 后恢复先结算子调用）。
#[tokio::test]
async fn a_restart_keeps_the_store_and_drops_an_interrupted_scripts_writes() {
    let llm = DetachLlm::new();
    let mut gateway = start(&llm, 30, None).await;
    let session = open_session(&gateway).await;
    let (reply, _) = timed_say(
        &gateway,
        &session,
        "s1",
        &script("store('k', { ids: [1, 2] }); text('存了')", 30),
    )
    .await;
    assert!(reply.contains("存了"), "{reply}");
    let slow = "store('k', '打断前写的');\nawait $`for i in $(seq 30); do sleep 1; done`;\nstore('k', '打断后写的');\ntext('不该到这');";
    let (reply, _) = timed_say(&gateway, &session, "s2", &script(slow, 1)).await;
    assert!(reply.contains("已转后台 #"), "{reply}");
    gateway.stop().await;

    let mut second = start(&llm, 30, Some(&gateway.home)).await;
    wait_keyed(&second, "monitor-end:", Duration::from_secs(20)).await;
    let (reply, _) = timed_say(
        &second,
        &session,
        "s3",
        &script("text(JSON.stringify(load('k')))", 30),
    )
    .await;
    assert!(reply.contains(r#"{"ids":[1,2]}"#), "{reply}");
    second.stop().await;
}

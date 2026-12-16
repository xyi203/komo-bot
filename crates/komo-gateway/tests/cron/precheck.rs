//! `komo automation create --precheck`：到点先跑一条命令，退出码 0 才起这一次。走真 Gateway、真 `bash`。

use std::sync::Arc;

use komo_kernel::cron::{CronFiring, FiringStatus};
use komo_kernel::types::ids::CronJobId;

use crate::harness::*;

async fn create(gw: &Gw, extra: serde_json::Value) -> (u16, String) {
    let mut body = serde_json::json!({
        "request_key": format!("t:{}", uuid::Uuid::now_v7()),
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "title": "盯着",
        "prompt": "看看",
    });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    gw.post("/v1/automations", body).await
}

async fn created(gw: &Gw, precheck: &str) -> CronJobId {
    let (status, text) = create(gw, serde_json::json!({ "precheck": precheck })).await;
    assert_eq!(status, 200, "{text}");
    let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
    CronJobId::from_raw(reply["handle"].as_str().unwrap())
}

/// 把槽位拨到过去再扫一轮，返回最近一次触发记录。
async fn slot(gw: &Gw, id: &CronJobId) -> CronFiring {
    let job = gw.state().cron.get(id).await.unwrap().unwrap();
    gw.state()
        .cron
        .advance(
            id,
            Some(jiff::Timestamp::now() - jiff::SignedDuration::from_secs(1)),
            job.status,
            None,
        )
        .await
        .unwrap();
    gw.tick().await;
    gw.firings(id).await.into_iter().next().expect("有触发记录")
}

/// 退出码非 0：不问模型、记成跳过并说出退出码与最后一行输出；条件成立之后的下一槽照常触发；手动 run 不问预检。
#[tokio::test]
async fn the_slot_fires_only_when_the_precheck_exits_zero() {
    let home = Home::new();
    let llm = FakeLlm::new(vec![]);
    let gw = home.start(Arc::clone(&llm)).await;
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("flag");
    let id = created(
        &gw,
        &format!(
            "test -f '{}' || {{ echo 还没有新的; exit 1; }}",
            flag.display()
        ),
    )
    .await;

    let (_, shown) = gw.get(&format!("/v1/automations/{id}")).await;
    assert!(shown.contains("\"precheck\":\"test -f"), "{shown}");

    let quiet = slot(&gw, &id).await;
    assert_eq!(quiet.status, FiringStatus::Skipped, "{quiet:?}");
    assert_eq!(quiet.error.as_deref(), Some("预检：退出码 1：还没有新的"));
    assert_eq!(quiet.session, None);
    assert_eq!(llm.turns(), 0, "跳过的一槽不花模型");

    let (status, text) = gw
        .post(&format!("/v1/automations/{id}/run"), serde_json::json!({}))
        .await;
    assert_eq!(status, 200, "手动 run 不问预检：{text}");

    std::fs::write(&flag, "").unwrap();
    let fired = slot(&gw, &id).await;
    assert_ne!(fired.status, FiringStatus::Skipped, "{fired:?}");
    assert!(fired.run.is_some(), "{fired:?}");
    gw.stop().await;
}

/// 预检自己写坏了（找不到命令）：记成出错，不装作「不必跑」；同一轮里别的定时照跑。
#[tokio::test]
async fn a_broken_precheck_is_an_error_and_does_not_hold_up_the_others() {
    let home = Home::new();
    let gw = home.start(FakeLlm::new(vec![])).await;
    let broken = created(&gw, "komo-no-such-command-here").await;
    let fine = created(&gw, "true").await;
    for id in [&broken, &fine] {
        let job = gw.state().cron.get(id).await.unwrap().unwrap();
        gw.state()
            .cron
            .advance(
                id,
                Some(jiff::Timestamp::now() - jiff::SignedDuration::from_secs(1)),
                job.status,
                None,
            )
            .await
            .unwrap();
    }
    let tick = gw.tick().await;
    assert_eq!(tick.fired.len(), 1, "{tick:?}");
    assert_eq!(tick.fired[0].job, fine);

    let firing = gw.firings(&broken).await.remove(0);
    assert_eq!(firing.status, FiringStatus::Error, "{firing:?}");
    let error = firing.error.unwrap();
    assert!(error.starts_with("预检没跑成：退出码 127"), "{error}");
    let job = gw.state().cron.get(&broken).await.unwrap().unwrap();
    assert!(
        job.next_run_at.unwrap() > jiff::Timestamp::now(),
        "槽位照样往前推"
    );
    gw.stop().await;
}

/// 一次性的不收预检：跳过了就再也不响。
#[tokio::test]
async fn a_one_shot_refuses_a_precheck() {
    let home = Home::new();
    let gw = home.start(FakeLlm::new(vec![])).await;
    let (status, text) = gw
        .post(
            "/v1/automations",
            serde_json::json!({
                "request_key": "t:once",
                "after_secs": 120,
                "prompt": "看看",
                "precheck": "true",
            }),
        )
        .await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("--precheck"), "{text}");
    gw.stop().await;
}

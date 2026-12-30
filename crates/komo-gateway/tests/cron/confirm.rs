//! 声明为对外的 MCP 工具（`tests/mcp/server.py` 的 `bump`，每执行一次往计数文件写一行）先问用户
//! （`docs/confirm.md`）：定时触发的 Run 和用户自己的 Run 一样，不执行、出一张确认卡，点了才做。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use komo_kernel::types::turn::RoundInput;

use crate::harness::*;

fn daily() -> serde_json::Value {
    serde_json::json!({
        "name": "bump-daily",
        "schedule": "0 9 * * *",
        "timezone": "Asia/Shanghai",
        "prompt": "加一",
    })
}

/// 默认的 home 加一台 `demo` 服务器，`bump` 声明为对外。
fn home_with_outward() -> (Home, PathBuf) {
    outward_home("")
}

/// 同上，`extra` 是追加在 config.toml 末尾的段（例如 `[push]`）。
pub(crate) fn outward_home(extra: &str) -> (Home, PathBuf) {
    let home = Home::new();
    let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mcp/server.py");
    let counter = home.path().join("bump.count");
    let config = format!(
        r#"{}
[mcp.servers.demo]
command = "python3"
args = ["{}", "{}"]
exposure = "direct"
outward = ["bump"]
{extra}
"#,
        home_config(),
        server.display(),
        counter.display(),
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    (home, counter)
}

pub(crate) fn bump_then(text: &str) -> Arc<FakeLlm> {
    FakeLlm::new(vec![vec![
        call_round(1, "pc-1", "mcp__demo__bump", serde_json::json!({})),
        text_round(2, text),
    ]])
}

fn tool_results(llm: &FakeLlm) -> Vec<String> {
    llm.inputs
        .lock()
        .unwrap()
        .iter()
        .filter_map(|input| match input {
            RoundInput::ToolResults { results, .. } => Some(
                results
                    .iter()
                    .map(|result| result.content.clone())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

#[tokio::test]
async fn a_cron_run_leaves_a_card_and_the_outward_call_runs_once_the_user_agrees() {
    let (home, counter) = home_with_outward();
    let bump = |call: &str| {
        vec![
            call_round(1, call, "mcp__demo__bump", serde_json::json!({})),
            text_round(2, "好"),
        ]
    };
    let llm = FakeLlm::new(vec![bump("pc-1"), bump("pc-2")]);
    let gw = home.start(Arc::clone(&llm)).await;
    let job = gw.add_job(daily()).await;
    gw.make_due(&job.id).await;
    let run = gw.tick().await.fired[0].run.clone();
    gw.wait_state(&run, |s| s.is_terminal(), "终态").await;
    assert_eq!(lines(&counter), 0, "点之前不执行");
    let results = tool_results(&llm);
    assert!(
        results.iter().any(|text| text.contains("要用户同意")),
        "{results:?}"
    );

    let activity = format!("/v1/bots/{DEFAULT_BOT_ID}/activity");
    let (_, body) = gw.get_json(&activity).await;
    let cards = body["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1, "{body}");
    assert_eq!(cards[0]["content"]["kind"], "confirm");
    let path = format!("/v1/cards/{}", cards[0]["id"].as_str().unwrap());
    let (status, body) = gw
        .post_json(&path, serde_json::json!({ "choice": "once" }))
        .await;
    assert_eq!(status, 200, "{body}");
    for _ in 0..200 {
        if lines(&counter) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(lines(&counter), 1);
    let (status, _) = gw
        .post_json(&path, serde_json::json!({ "choice": "once" }))
        .await;
    assert_eq!(status, 409);
    gw.stop().await;
}

#[tokio::test]
async fn a_user_run_asks_before_the_same_outward_tool() {
    let (home, counter) = home_with_outward();
    let gw = home.start(bump_then("等你点")).await;
    let session = gw.open_session().await;
    let run = gw.submit(&session, "bump-1", "加一").await.run;
    gw.wait_state(&run, |s| s.is_terminal(), "终态").await;
    assert_eq!(lines(&counter), 0);
    gw.stop().await;
}

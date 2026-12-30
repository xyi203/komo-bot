//! 被点名的对外工具在无人值守的 Run 里直接拒绝（`docs/lean.md` 第二次修订 §2、D5）：Cron 触发的 Run
//! 调一个声明为对外的 MCP 工具（`tests/mcp/server.py` 的 `bump`，每执行一次往计数文件写一行），
//! 不执行、不挂确认卡，报错告诉模型先 `item.ask`；有人值守的 Run 照常执行。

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
async fn a_cron_run_is_refused_an_outward_mcp_call_and_told_to_ask_the_owner_first() {
    let (home, counter) = home_with_outward();
    let llm = bump_then("那我先问用户");
    let gw = home.start(Arc::clone(&llm)).await;
    let job = gw.add_job(daily()).await;
    gw.make_due(&job.id).await;
    let run = gw.tick().await.fired[0].run.clone();

    gw.wait_state(&run, |s| s.is_terminal(), "终态").await;
    assert_eq!(lines(&counter), 0, "无人值守时不执行");
    let results = tool_results(&llm);
    assert!(
        results
            .iter()
            .any(|text| text.contains("mcp__demo__bump 需要用户同意")),
        "{results:?}"
    );
    assert!(
        results
            .iter()
            .any(|text| text.contains(r#"tools.item({ action: "ask""#)),
        "{results:?}"
    );
    assert!(
        gw.interventions().await.is_empty(),
        "不再挂确认卡：{:?}",
        gw.interventions().await
    );
    let (_, chats) = gw.get_json("/v1/chats").await;
    assert_eq!(chats["waitingCount"], 0, "没有停在确认上的 Run：{chats}");
    gw.stop().await;
}

#[tokio::test]
async fn a_user_run_calls_the_same_outward_tool_without_a_card() {
    let (home, counter) = home_with_outward();
    let gw = home.start(bump_then("加好了")).await;
    let session = gw.open_session().await;
    let run = gw.submit(&session, "bump-1", "加一").await.run;
    gw.wait_state(&run, |s| s.is_terminal(), "终态").await;
    assert_eq!(lines(&counter), 1);
    assert!(gw.interventions().await.is_empty());
    gw.stop().await;
}

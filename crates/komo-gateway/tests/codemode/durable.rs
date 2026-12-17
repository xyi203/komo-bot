//! codemode 在 Durable 存储上（`docs/storage-durable-d5.md` W4b）：真 Gateway + djs（JS/TS）。

use std::sync::Arc;

use komo_gateway::service::test_support::harness::{
    FakeLlm, Gw, Home, call_round, config_toml, text_round,
};
use komo_kernel::types::status::RunState;

use super::tool_results;

/// 跑一段脚本，交回模型看到的那条工具结果。
async fn run_script(home: &Home, code: &str) -> (Gw, Arc<FakeLlm>, String) {
    run_script_with(
        home,
        serde_json::json!({ "description": "测试脚本", "code": code }),
    )
    .await
}

/// 同上，模型给的参数原样（可带 `timeout_s`）。
async fn run_script_with(home: &Home, arguments: serde_json::Value) -> (Gw, Arc<FakeLlm>, String) {
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "pc-1", "codemode", arguments),
        text_round(2, "好了"),
    ]]);
    let gw = home.start(Arc::clone(&llm)).await;
    assert!(
        gw.state()
            .tool_names()
            .iter()
            .any(|name| name == "codemode"),
        "codemode 该总是挂上"
    );
    let session = gw.open_session().await;
    let run = gw.submit(&session, "cm-1", "跑脚本").await.run;
    let detail = gw.wait_terminal(&run).await;
    assert_eq!(detail.summary.state, RunState::Completed, "{detail:?}");
    let result = tool_results(&llm).pop().expect("有一条工具结果");
    (gw, llm, result)
}

/// 脚本并发读两个文件、只把过滤后的那几行交回来，不停下来问人。
#[tokio::test]
async fn a_script_reads_and_filters_and_only_the_filtered_text_comes_back() {
    let home = Home::new();
    std::fs::create_dir_all(home.workspace()).unwrap();
    std::fs::write(home.workspace().join("a.log"), "ok 1\nERROR disk\nok 2\n").unwrap();
    std::fs::write(home.workspace().join("b.log"), "ok 3\nERROR net\n").unwrap();
    let code = r#"
const names = ["a.log", "b.log"];
const rs = await Promise.all(names.map((path) => tools.read({ path })));
const hits: string[] = [];
for (let i = 0; i < names.length; i++) {
  for (const line of rs[i].text.split("\n")) {
    if (line.includes("ERROR")) hits.push(`${names[i]}: ${line}`);
  }
}
text(hits.join("\n"));
"#;
    let (_gw, llm, result) = run_script(&home, code).await;
    assert!(result.contains("a.log: ERROR disk"), "{result}");
    assert!(result.contains("b.log: ERROR net"), "{result}");
    assert!(!result.contains("ok 1"), "过滤掉的不该回来：{result}");
    // 两次顺利的读：不附调用摘要，也没有外层抬头。
    assert!(!result.contains("调用了"), "{result}");
    assert!(!result.contains("[codemode ·"), "{result}");
    assert_eq!(tool_results(&llm).len(), 1, "脚本里的两次读不进模型的消息");
}

/// `$` 与 `edit` 在脚本里能调，两条 shell 写文件也能并发发出；改动不因脚本后面的步骤回滚。
#[tokio::test]
async fn shell_writes_and_edits_inside_a_script_land_including_two_in_parallel() {
    let home = Home::new();
    std::fs::create_dir_all(home.workspace()).unwrap();
    let code = r#"
const rs = await Promise.allSettled([
  $`printf 'alpha\n' > a.txt`,
  $`printf 'beta\n' > b.txt`,
]);
text(rs.map((r) => r.status === "fulfilled"));
const e = await edit({ path: "a.txt", edits: [{ match_text: "alpha", replace_text: "ALPHA" }] });
text(e.status);
"#;
    let (_, _, result) = run_script(&home, code).await;
    assert!(result.contains("true,\n  true"), "{result}");
    assert!(result.contains("completed"), "{result}");
    assert!(
        !result.contains("调用了"),
        "顺利的三次调用不附摘要：{result}"
    );
    let read = |name: &str| std::fs::read_to_string(home.workspace().join(name)).unwrap();
    assert_eq!(read("a.txt"), "ALPHA\n");
    assert_eq!(read("b.txt"), "beta\n");
}

/// 脚本里不能再调 `codemode`：字面写着 `tools.codemode(` 的脚本在运行前就被拒，前面那句 `text` 也没机会跑；
/// 旧的 `task` / `write` / `rg` 工具已经删了，脚本的工具表里没有它们，`tools["task"]` 也调不到。
#[tokio::test]
async fn a_recursive_script_is_refused_literally_and_removed_tools_are_not_there() {
    let home = Home::new();
    let (_, _, result) = run_script(
        &home,
        "text('started');\nawait tools.codemode({ description: 'x', code: 'text(1)' });\n",
    )
    .await;
    assert!(result.contains("脚本里调不了 codemode"), "{result}");
    assert!(!result.contains("started"), "脚本不该跑过：{result}");

    let code = r#"
try {
  await tools["task"]({ prompt: "x" });
} catch (error) {
  text("refused: " + (error as Error).message);
}
text([TOOLS.includes("task"), TOOLS.includes("write"), TOOLS.includes("rg"), TOOLS.includes("bash")]);
"#;
    let (_, _, result) = run_script(&home, code).await;
    assert!(
        result.contains("refused: ") && result.contains("没有叫 task 的工具"),
        "{result}"
    );
    assert!(
        result.contains("false,\n  false,\n  false,\n  true"),
        "{result}"
    );
}

/// 工作区外的读取在脚本里照样放行（D8：内层只看计划是不是只读，与 auto 一致），不会停下来等人。
#[tokio::test]
async fn a_read_outside_the_workspace_is_allowed_inside_a_script() {
    let home = Home::new();
    let outside = home.path().join("outside.txt");
    std::fs::write(&outside, "外面那一行\n").unwrap();
    let code = format!(
        "const body = (await tools.read({{ path: {:?} }})).text;\ntext('read: ' + body.trim());",
        outside.display().to_string()
    );
    let (_gw, _, result) = run_script(&home, &code).await;
    assert!(result.contains("read: 外面那一行"), "{result}");
}

/// 跑过 `timeout_s` 的脚本不被杀，整段转后台（codemode 第二批）：这次调用带着已有输出和
/// 「已转后台 #短号」结束，Run 照常收尾。
#[tokio::test]
async fn a_runaway_script_yields_at_its_timeout_s() {
    let home = Home::new();
    let (_, _, result) = run_script_with(
        &home,
        serde_json::json!({ "description": "死循环", "code": "text('开始');\nwhile (true) {}", "timeout_s": 2 }),
    )
    .await;
    assert!(result.contains("[脚本到点 2s，已转后台 #"), "{result}");
    assert!(result.contains("别改它正在写的文件"), "{result}");
    assert!(result.contains("komo monitor wait"), "{result}");
    assert!(
        result.contains("开始"),
        "让出之前的输出要还给模型：{result}"
    );
}

/// `timeout_s` 超过 home 会话的上限：脚本不运行，报错写明上限和更久的做法。
#[tokio::test]
async fn a_timeout_beyond_the_home_cap_is_refused_with_the_next_step() {
    let home = Home::with_config(&config_toml("[execution]\nscript_timeout_max_secs = 30\n"));
    let (_, _, result) = run_script_with(
        &home,
        serde_json::json!({ "description": "太久", "code": "text('不该跑')", "timeout_s": 31 }),
    )
    .await;
    assert!(result.contains("超过 home 会话的上限 30 秒"), "{result}");
    assert!(result.contains("komo monitor start --on-exit"), "{result}");
    assert!(!result.contains("不该跑"), "{result}");
}

/// 缺 `description`：参数被拒，脚本没有运行。
#[tokio::test]
async fn a_script_without_a_description_is_refused() {
    let home = Home::new();
    let (_, _, result) =
        run_script_with(&home, serde_json::json!({ "code": "text('不该跑')" })).await;
    assert!(result.contains("description"), "{result}");
    assert!(!result.contains("不该跑"), "{result}");
}

#[tokio::test]
async fn a_bash_preview_can_be_followed_by_reading_its_complete_artifact_inside_the_script() {
    let home = Home::with_config(&config_toml("[execution]\nmodel_result_bytes = 1024\n"));
    let code = r#"
const r = await tools.bash({
  command: "printf 'FIRST_OUT\\n'; for ((i=0; i<1000; i++)); do printf 'line %04d data\\n' \"$i\"; done; printf 'LAST_OUT\\n'; printf 'STDERR_OUT\\n' >&2; exit 7",
});
const ref = r.text.split("完整输出：")[1].split("（")[0].trim();
const full = (await tools.read({ path: ref })).text;
text({
  status: r.status,
  exit: r.result.exit_code,
  head: r.text.includes("FIRST_OUT"),
  tail_in_head: r.text.includes("LAST_OUT"),
  omitted: r.text.includes("中间省略"),
  notice: r.text.includes("超过单条结果上限"),
  full_head: full.includes("FIRST_OUT"),
  full_tail: full.includes("LAST_OUT"),
  stderr: full.includes("STDERR_OUT"),
});
"#;
    let (_gw, _, result) = run_script(&home, code).await;
    for expected in [
        "\"status\": \"failed\"",
        "\"exit\": 7",
        "\"head\": true",
        // 中段截断（`docs/lean.md` §4.4）：头尾都在正文里，结论与退出状态不会被裁掉，中间写明省了多少。
        "\"tail_in_head\": true",
        "\"omitted\": true",
        "\"notice\": true",
        "\"full_head\": true",
        "\"full_tail\": true",
        "\"stderr\": true",
    ] {
        assert!(result.contains(expected), "{expected}: {result}");
    }
}

/// 并行的两个 `edit` 改同一个文件的两处：不能有一处被悄悄覆盖掉——要么都改上，要么后一个得到冲突失败。
#[tokio::test]
async fn two_parallel_edits_of_one_file_never_lose_an_update_silently() {
    let home = Home::new();
    std::fs::create_dir_all(home.workspace()).unwrap();
    std::fs::write(home.workspace().join("f.txt"), "one\ntwo\n").unwrap();
    let code = r#"
const rs = await Promise.allSettled([
  tools.edit({ path: "f.txt", edits: [{ match_text: "one", replace_text: "ONE" }] }),
  tools.edit({ path: "f.txt", edits: [{ match_text: "two", replace_text: "TWO" }] }),
]);
text(rs.map((r) => r.status === "fulfilled" ? r.value.status : "rejected"));
text(rs.map((r) => r.status === "fulfilled" ? r.value.text : r.reason.message));
"#;
    let (_, _, result) = run_script(&home, code).await;
    let body = std::fs::read_to_string(home.workspace().join("f.txt")).unwrap();
    let applied = ["ONE", "TWO"].iter().filter(|s| body.contains(*s)).count();
    let failed = result.matches("\"failed\"").count() + result.matches("\"rejected\"").count();
    assert_eq!(applied + failed, 2, "{result}\n{body}");
    if failed > 0 {
        assert!(result.contains("版本冲突"), "{result}");
    }
}

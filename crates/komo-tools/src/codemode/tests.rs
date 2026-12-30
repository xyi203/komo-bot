//! 进程内 worker 上的 djs 引擎、流式并发协议与安全边界测试；真子进程的验收在 `crates/komo/tests`。

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use komo_kernel::types::tool::ToolNamespace;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::djs::DjsEngine;
use super::engine::{EngineHost, ScriptEngine, ToolCall};
use super::worker::{Limits, Request};
use super::*;

const TIMEOUT: Duration = Duration::from_secs(30);

async fn run(code: &str, tools: &[&str]) -> ScriptOutcome {
    let tools: Vec<String> = tools.iter().map(|name| (*name).to_string()).collect();
    Worker::in_process()
        .run(
            code,
            &tools,
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err("本测试不调工具".to_string()) },
        )
        .await
}

#[tokio::test]
async fn typescript_script_talks_to_the_host_and_returns_only_its_text() {
    let outcome = Worker::in_process()
        .run(
            r#"
interface ReadRes { status: string; text: string }
const r = (await tools.read({ path: "a.txt" })) as ReadRes;
text(r.text.toUpperCase());
console.log("done", 42);
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, args| async move {
                assert_eq!(name, "read");
                assert_eq!(args["path"], "a.txt");
                Ok(json!({ "status": "completed", "text": "hello" }))
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["HELLO".to_string()]);
    assert_eq!(outcome.console, "done 42\n");
}

#[tokio::test]
async fn top_level_return_works_without_calling_text() {
    let outcome = run(
        "const nums: number[] = [1, 2, 3, 4]; return { sum: nums.reduce((a, b) => a + b, 0) };",
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(parsed, json!({ "sum": 10 }));
}

#[tokio::test]
async fn hyphens_and_underscores_alias_the_same_tool_and_undefined_args_are_stripped() {
    let outcome = Worker::in_process()
        .run(
            r#"
const a = await tools.mcp__dev_radius__search({ q: "x", limit: 2, empty: undefined });
const b = await tools["mcp__dev-radius__search"]({ q: "y" });
text([a.args, b.args, tools["mcp__dev-radius__search"] === tools.mcp__dev_radius__search]);
"#,
            &["mcp__dev-radius__search".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, args| async move {
                assert_eq!(name, "mcp__dev-radius__search");
                Ok(json!({ "args": args }))
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    let echoed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(
        echoed,
        json!([{ "q": "x", "limit": 2 }, { "q": "y" }, true])
    );
}

#[tokio::test]
async fn a_refused_call_rejects_with_a_real_tool_error_distinct_from_type_error() {
    let outcome = Worker::in_process()
        .run(
            r#"
let caughtTool = false;
let msg = "";
try {
  await tools.write({ path: "x" });
} catch (e) {
  caughtTool = e instanceof ToolError;
  msg = (e as Error).message;
}
let ownIsTool = false;
try {
  throw new TypeError("plain");
} catch (e) {
  ownIsTool = e instanceof ToolError;
}
text({ caughtTool, msg, ownIsTool });
"#,
            &["write".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err("会改东西".to_string()) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(
        parsed,
        json!({ "caughtTool": true, "msg": "会改东西", "ownIsTool": false })
    );
}

#[tokio::test]
async fn an_unknown_tool_name_throws_tool_error_with_closest_suggestions() {
    let outcome = run(
        "await tools.mcp_memos_search_memos({})",
        &["read", "rg", "mcp__memos__search_memos"],
    )
    .await;
    let error = outcome.error.unwrap();
    assert!(error.contains("ToolError"), "{error}");
    assert!(
        error.contains("最接近的是 tools.mcp__memos__search_memos"),
        "{error}"
    );
}

#[tokio::test]
async fn unknown_tool_name_is_caught_by_promise_all_settled_without_aborting_peers() {
    let outcome = Worker::in_process()
        .run(
            r#"
const [bad, good] = await Promise.allSettled([
  tools.mcp__memos__memo_search_memos({ query: "x" }),
  tools.read({ path: "ok.txt" }),
]);
text({
  badStatus: bad.status,
  badIsToolError: bad.status === "rejected" && bad.reason instanceof ToolError,
  badMsg: bad.status === "rejected" ? bad.reason.message : "",
  goodStatus: good.status,
  goodVal: good.status === "fulfilled" ? good.value.text : "",
});
"#,
            &["read".into(), "mcp__memos__memo_list_memos".into()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, _| async move { Ok(json!({ "status": "completed", "text": name })) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(parsed["badStatus"], "rejected");
    assert_eq!(parsed["badIsToolError"], true);
    assert!(
        parsed["badMsg"]
            .as_str()
            .unwrap()
            .contains("最接近的是 tools.mcp__memos__memo_list_memos"),
        "{parsed}"
    );
    assert_eq!(parsed["goodStatus"], "fulfilled");
    assert_eq!(parsed["goodVal"], "read");
}

#[tokio::test]
async fn tools_can_be_bound_stored_and_checked_with_in() {
    let outcome = Worker::in_process()
        .run(
            r#"
const read = tools.read;
const fns = { rg: tools.rg };
const [a, b, c] = await Promise.all([
  read({ path: "a" }),
  fns.rg({ pattern: "b" }),
  tools["read"]({ path: "c" }),
]);
text([a.n, b.n, c.n, "nope" in tools, "read" in tools]);
"#,
            &["read".to_string(), "rg".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, _| async move { Ok(json!({ "n": name })) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let seen: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(seen, json!(["read", "rg", "read", false, true]));
}

#[tokio::test]
async fn an_exception_keeps_the_partial_output_and_reports_the_exact_user_line() {
    let outcome = run("text('前半');\nconst x = 1;\nthrow new Error('坏了');", &[]).await;
    assert_eq!(outcome.outputs, vec!["前半".to_string()]);
    let error = outcome.error.unwrap();
    assert!(error.contains("Error: 坏了"), "{error}");
    assert!(error.contains("codemode.ts:3"), "{error}");
}

#[tokio::test]
async fn a_script_makes_at_most_256_tool_calls() {
    let outcome = Worker::in_process()
        .run(
            r#"
const ps = [];
for (let i = 0; i < 300; i++) ps.push(tools.echo({ i }));
const rs = await Promise.allSettled(ps);
text(rs.filter((r) => r.status === "rejected").length);
"#,
            &["echo".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Ok(json!({})) },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["44".to_string()]);
}

#[tokio::test]
async fn the_sandbox_has_no_io_or_env_and_freezes_builtins() {
    let outcome = run(
        r#"
let frozen = false;
try { (Array.prototype as any).hack = 1; } catch { frozen = true; }
text({
  frozen,
  fetch: typeof (globalThis as any).fetch,
  process: typeof (globalThis as any).process,
  require: typeof (globalThis as any).require,
  Deno: typeof (globalThis as any).Deno,
  Bun: typeof (globalThis as any).Bun,
});
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    let verdict: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(
        verdict,
        json!({
            "frozen": true,
            "fetch": "undefined",
            "process": "undefined",
            "require": "undefined",
            "Deno": "undefined",
            "Bun": "undefined",
        })
    );
}

#[tokio::test]
async fn text_formats_objects_sets_maps_bigints_and_utf8() {
    let outcome = run(
        r#"
text({ z: 1, a: [1, 2.5, true, null], 中: "文\n", s: new Set([1, 2]), b: 9007199254740993n });
text(7);
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(
        parsed,
        json!({
            "z": 1,
            "a": [1, 2.5, true, null],
            "中": "文\n",
            "s": [1, 2],
            "b": "9007199254740993",
        })
    );
    assert_eq!(outcome.outputs[1], "7");
}

#[tokio::test]
async fn discovery_ranks_cjk_and_english_queries_and_describes_namespaces() {
    let catalog = ScriptCatalog {
        tools: vec![
            ScriptTool {
                name: "read".into(),
                description: "读取本地文件内容".into(),
                parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
                namespace: None,
            },
            ScriptTool {
                name: "mcp__dev-radius__search_issues".into(),
                description: "按关键词搜索线上工单与缺陷".into(),
                parameters: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
                namespace: Some("mcp__dev-radius".into()),
            },
            ScriptTool {
                name: "mcp__notes__find_notes".into(),
                description: "Find personal notes by query".into(),
                parameters: json!({ "type": "object" }),
                namespace: Some("mcp__notes".into()),
            },
        ],
        namespaces: vec![
            ToolNamespace {
                name: "mcp__dev-radius".into(),
                server: "dev-radius".into(),
                description: Some("研发工单系统".into()),
                instructions: Some("查询工单时先限定项目".into()),
            },
            ToolNamespace {
                name: "mcp__notes".into(),
                server: "notes".into(),
                description: Some("Notes".into()),
                instructions: None,
            },
        ],
    };
    let outcome = Worker::in_process()
        .run(
            r#"
const cjk = searchTools("搜索工单");
const en = search_tools("personal note", 5, "notes");
const tool = describeTool("mcp__dev_radius__search_issues");
const ns = describeNamespace("dev_radius");
text({ cjk, en, toolName: tool?.name, nsTools: ns?.tools, all: ALL_TOOLS.map((t) => t.name) });
"#,
            &[
                "read".into(),
                "mcp__dev-radius__search_issues".into(),
                "mcp__notes__find_notes".into(),
            ],
            &catalog,
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(parsed["cjk"][0]["name"], "mcp__dev_radius__search_issues");
    assert_eq!(parsed["en"][0]["name"], "mcp__notes__find_notes");
    assert_eq!(parsed["toolName"], "mcp__dev_radius__search_issues");
    assert_eq!(parsed["nsTools"], json!(["mcp__dev_radius__search_issues"]));
    assert_eq!(
        parsed["all"],
        json!([
            "read",
            "mcp__dev_radius__search_issues",
            "mcp__notes__find_notes"
        ])
    );
}

#[tokio::test]
async fn search_tools_ranks_filtered_list_for_search_query_across_large_catalog() {
    let mut tools = vec![
        ScriptTool {
            name: "rg".into(),
            description: "Search files with ripgrep regex".into(),
            parameters: json!({ "type": "object", "properties": { "pattern": { "type": "string" } } }),
            namespace: None,
        },
        ScriptTool {
            name: "read".into(),
            description: "Read local file contents".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
            namespace: None,
        },
        ScriptTool {
            name: "mcp__memos__memo_list_memos".into(),
            description: "List memos.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "CEL expression such as content.contains(\"xxx\") or tag in [\"work\"]. Supports pagination and ordering across all fields." },
                    "pageSize": { "type": "integer", "description": "Maximum number of memos to return per page" },
                    "pageToken": { "type": "string", "description": "Page token from previous ListMemos call" }
                }
            }),
            namespace: Some("mcp__memos".into()),
        },
    ];
    for action in [
        "get_memo",
        "create_memo",
        "update_memo",
        "delete_memo",
        "list_memo_comments",
        "create_memo_comment",
        "list_memo_reactions",
        "upsert_memo_reaction",
        "delete_memo_reaction",
        "list_memo_attachments",
        "set_memo_attachments",
        "list_memo_relations",
        "set_memo_relations",
        "rename_memo_tag",
        "delete_memo_tag",
    ] {
        tools.push(ScriptTool {
            name: format!("mcp__memos__memo_{action}"),
            description: format!("Memo {action}"),
            parameters: json!({ "type": "object", "properties": { "name": { "type": "string" } } }),
            namespace: Some("mcp__memos".into()),
        });
    }
    for i in 0..30 {
        tools.push(ScriptTool {
            name: format!("mcp__grafana__search_resource_{i}"),
            description: format!("Search Grafana resource {i}"),
            parameters: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
            namespace: Some("mcp__grafana".into()),
        });
    }
    let catalog = ScriptCatalog {
        tools,
        namespaces: vec![
            ToolNamespace {
                name: "mcp__memos".into(),
                server: "memos".into(),
                description: Some("Personal memos server".into()),
                instructions: Some(
                    "Long memos API instructions repeated across every memos tool.".into(),
                ),
            },
            ToolNamespace {
                name: "mcp__grafana".into(),
                server: "grafana".into(),
                description: Some("Grafana observability".into()),
                instructions: None,
            },
        ],
    };
    let tool_names: Vec<String> = catalog.tools.iter().map(|t| t.name.clone()).collect();
    let outcome = Worker::in_process()
        .run(
            r#"
const en = searchTools("search memos");
const zh = searchTools("搜索 memos");
text({
  enTop3: en.slice(0, 3).map((t) => t.name),
  zhTop3: zh.slice(0, 3).map((t) => t.name),
});
"#,
            &tool_names,
            &catalog,
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    let en_top3 = parsed["enTop3"].as_array().unwrap();
    assert_eq!(
        en_top3[0], "mcp__memos__memo_list_memos",
        "expected memo_list_memos #1 for 'search memos', got {en_top3:?}"
    );
    let zh_top3 = parsed["zhTop3"].as_array().unwrap();
    assert_eq!(
        zh_top3[0], "mcp__memos__memo_list_memos",
        "expected memo_list_memos #1 for '搜索 memos', got {zh_top3:?}"
    );
}

#[tokio::test]
async fn the_clock_and_entropy_come_from_the_host() {
    let code = "text([Date.now(), Math.random(), Math.random()]);";
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let outcome = Worker::in_process()
        .run(
            code,
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let parsed: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    let now = parsed[0].as_i64().unwrap();
    assert!((before - 1000..before + 60_000).contains(&now), "{now}");
    let (one, two) = (parsed[1].as_f64().unwrap(), parsed[2].as_f64().unwrap());
    assert!((0.0..1.0).contains(&one) && (0.0..1.0).contains(&two));
    assert_ne!(one, two);
}

#[tokio::test]
async fn a_worker_that_speaks_another_protocol_is_refused_before_the_script_runs() {
    let stale = Hello {
        protocol: WORKER_PROTOCOL - 1,
        ..Hello::current()
    };
    let outcome = Worker::in_process_as(stale)
        .run(
            "text('ran')",
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert!(outcome.incompatible.unwrap().contains("重启 Gateway"));
    assert!(outcome.outputs.is_empty());
}

#[tokio::test]
async fn a_worker_from_another_engine_build_is_refused_before_the_script_runs() {
    let stale = Hello {
        engine: "djs-00000000".into(),
        ..Hello::current()
    };
    let outcome = Worker::in_process_as(stale)
        .run(
            "text('ran')",
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert!(outcome.incompatible.unwrap().contains("重启 Gateway"));
    assert!(outcome.outputs.is_empty());
}

/// 安装脚本换了磁盘上的二进制、Gateway 还没重启：协议与引擎构建号没变就照常跑。
#[tokio::test]
async fn a_worker_from_another_komo_build_on_the_same_protocol_still_runs() {
    let newer = Hello {
        komo: "99.0.0".into(),
        ..Hello::current()
    };
    let outcome = Worker::in_process_as(newer)
        .run(
            "text('ran')",
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert!(outcome.incompatible.is_none(), "{:?}", outcome.incompatible);
    assert_eq!(outcome.outputs, vec!["ran".to_string()]);
}

fn rendezvous()
-> impl FnMut(String, Value) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    move |name, args| {
        let barrier = barrier.clone();
        Box::pin(async move {
            barrier.wait().await;
            Ok(json!({
                "status": "completed",
                "text": format!("{name}:{}", args["path"].as_str().unwrap_or_default())
            }))
        })
    }
}

#[tokio::test]
async fn promise_all_runs_calls_concurrently_and_returns_in_argument_order() {
    let outcome = Worker::in_process()
        .run(
            r#"
const [a, b] = await Promise.all([
  tools.read({ path: "a" }),
  tools.read({ path: "b" }),
]);
text([a.text, b.text]);
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            Duration::from_secs(5),
            rendezvous(),
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["[\n  \"read:a\",\n  \"read:b\"\n]"]);
}

#[tokio::test]
async fn promise_all_settled_keeps_every_result_when_one_call_fails() {
    let outcome = Worker::in_process()
        .run(
            r#"
const rs = await Promise.allSettled([
  tools.read({ path: "a" }),
  tools.read({ path: "missing" }),
  tools.read({ path: "c" }),
]);
text(rs.map((r) => r.status === "fulfilled" ? r.value.text : r.reason.message));
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, args| async move {
                match args["path"].as_str() {
                    Some("missing") => Err("没有这个文件".to_string()),
                    path => Ok(json!({ "text": path })),
                }
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    let seen: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(seen, json!(["a", "没有这个文件", "c"]));
}

/// 流式 `wait` 核心验收：慢调用 `slow` 在闸门上卡住时，快链 `fast -> hop2` 不被批次屏障拖住，
/// `hop2` 到达宿主后主动放开 `slow` 的闸门——如果还是旧的全量批次屏障，这个测试必死锁超时！
#[tokio::test]
async fn streaming_wait_lets_a_fast_chain_start_its_second_hop_while_a_slow_call_is_blocked() {
    let slow_gate = Arc::new(Notify::new());
    let outcome = Worker::in_process()
        .run(
            r#"
const [slow, fastChain] = await Promise.all([
  tools.slow({}),
  tools.fast({}).then((r) => tools.hop2({ from: r.v })),
]);
text([slow.v, fastChain.v]);
"#,
            &["slow".to_string(), "fast".to_string(), "hop2".to_string()],
            &ScriptCatalog::default(),
            Duration::from_secs(5),
            move |name, args| {
                let gate = slow_gate.clone();
                async move {
                    match name.as_str() {
                        "slow" => {
                            gate.notified().await;
                            Ok(json!({ "v": "S" }))
                        }
                        "fast" => Ok(json!({ "v": "F1" })),
                        "hop2" => {
                            // 第二跳启动证明 fast 已经在 slow 未完成前被流式交付！放开 slow。
                            gate.notify_one();
                            Ok(json!({ "v": format!("{}+H2", args["from"].as_str().unwrap()) }))
                        }
                        other => Err(format!("unknown {other}")),
                    }
                }
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    let seen: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(seen, json!(["S", "F1+H2"]));
}

#[tokio::test]
async fn calls_reach_the_host_in_script_order_and_unawaited_ones_still_finish() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let finished = Arc::new(AtomicUsize::new(0));
    let (log, done) = (seen.clone(), finished.clone());
    let outcome = Worker::in_process()
        .run(
            r#"
const ps = [0, 1, 2, 3, 4].map((i) => tools.read({ path: String(i) }));
tools.read({ path: "forgotten" });
const rs = await Promise.all(ps);
text(rs.length);
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            move |_, args| {
                log.lock()
                    .unwrap()
                    .push(args["path"].as_str().unwrap().to_string());
                let done = done.clone();
                async move {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    done.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({}))
                }
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["5".to_string()]);
    assert_eq!(
        *seen.lock().unwrap(),
        ["0", "1", "2", "3", "4", "forgotten"]
    );
    assert_eq!(finished.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn memory_cap_is_hard_and_cannot_be_caught_by_script() {
    let outcome = Worker::in_process()
        .with_memory_limit(8 << 20)
        .run(
            r#"
const chunks: string[] = [];
try {
  while (true) chunks.push("x".repeat(1 << 20));
} catch {
  text("swallowed");
}
"#,
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err(String::new()) },
        )
        .await;
    assert!(outcome.outputs.is_empty(), "OOM 绝不能被脚本 catch 吞掉");
    let err = outcome.error.unwrap();
    assert!(err.contains("内存超限"), "{err}");
}

#[test]
fn infinite_loop_stops_cleanly_in_process_by_fuel_and_deadline() {
    struct DummyHost;
    impl EngineHost for DummyHost {
        fn call(&mut self, _: Result<ToolCall, String>) -> Result<Value, String> {
            Err("unused".into())
        }
        fn defer(&mut self, _: u32, _: Result<ToolCall, String>) {}
        fn wait(&mut self, _: &[u32]) -> Vec<(u32, Result<Value, String>)> {
            Vec::new()
        }
        fn nondet(&mut self, ask: &Nondet) -> Result<Value, String> {
            match ask {
                Nondet::Clock => Ok(json!(0.0)),
                Nondet::Urandom { size } => Ok(json!("01".repeat(*size))),
            }
        }
        fn text(&mut self, _: String) -> Result<(), String> {
            Ok(())
        }
        fn store(&mut self, _: String, _: Option<String>) {}
    }
    let req = Request {
        code: "while (true) {}".into(),
        limits: Limits {
            max_memory: Some(16 << 20),
            max_turn_ms: Some(100),
            max_calls: Some(256),
        },
        ..Request::default()
    };
    let started = Instant::now();
    let end = DjsEngine.run(&req, &mut DummyHost);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(end.error.unwrap().contains("超时"));
}

#[test]
fn compile_check_rejects_python_syntax_with_migration_hint() {
    let err =
        worker::compile_check("import json\nfor p in ['a']:\n    tools.read(path=p)").unwrap_err();
    assert!(err.contains("SyntaxError"), "{err}");
    assert!(err.contains("TypeScript / JavaScript"), "{err}");
    assert!(worker::compile_check("const r = await tools.read({ path: 'a' }); text(r);").is_ok());
}

#[tokio::test]
async fn the_shell_entry_runs_bash_and_quotes_what_the_template_interpolates() {
    let outcome = Worker::in_process()
        .run(
            r#"
const name = "it's a file; rm -rf /";
const r = await $`cat ${name} ${["a b", "c"]} 'x\ny'`;
text(r.text);
"#,
            &["bash".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, args| async move {
                assert_eq!(name, "bash");
                Ok(json!({ "status": "completed", "text": args["command"] }))
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.outputs,
        vec![r#"cat 'it'\''s a file; rm -rf /' 'a b' 'c' 'x\ny'"#.to_string()]
    );
}

#[tokio::test]
async fn read_and_edit_are_short_for_the_tools_of_the_same_name() {
    let outcome = Worker::in_process()
        .run(
            r#"
const a = await read("a.png");
const b = await read({ path: "b.txt", start_line: 3 });
const c = await read("c.txt", { start_line: 5 });
const d = await edit({ path: "d.txt", edits: [{ match_text: "x", replace_text: "y" }] });
text([a, b, c, d]);
"#,
            &["read".to_string(), "edit".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |name, args| async move { Ok(json!({ "tool": name, "args": args })) },
        )
        .await;
    assert_eq!(outcome.error, None);
    let seen: Value = serde_json::from_str(&outcome.outputs[0]).unwrap();
    assert_eq!(
        seen,
        json!([
            { "tool": "read", "args": { "path": "a.png" } },
            { "tool": "read", "args": { "path": "b.txt", "start_line": 3 } },
            { "tool": "read", "args": { "path": "c.txt", "start_line": 5 } },
            { "tool": "edit", "args": { "path": "d.txt", "edits": [{ "match_text": "x", "replace_text": "y" }] } },
        ])
    );
}

#[tokio::test]
async fn an_entry_whose_tool_the_run_lacks_throws_a_tool_error_when_called() {
    let outcome = run(
        r#"
let msg = "";
try {
  await $`echo hi`;
} catch (e) {
  msg = e instanceof ToolError ? (e as Error).message : "不是 ToolError";
}
text(msg);
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["这次运行没有 bash 工具".to_string()]);
}

#[tokio::test]
async fn a_script_killed_at_its_deadline_hands_back_the_text_it_had_already_produced() {
    // 期限由测试自己拨到：脚本走到 `tools.slow` 时两段 `text()` 都已交出，这时才把时钟推过去。
    // 靠真等的话，机器一忙，脚本还没起来期限就到了。
    let deadline = Duration::from_secs(60);
    let outcome = Worker::in_process()
        .run(
            "text('第一步完成');\ntext('第二步完成');\nawait tools.slow({});\ntext('到不了');",
            &["slow".to_string()],
            &ScriptCatalog::default(),
            deadline,
            |_, _| async move {
                tokio::time::pause();
                tokio::time::advance(deadline).await;
                std::future::pending().await
            },
        )
        .await;
    assert!(outcome.timed_out, "{outcome:?}");
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("脚本超时"))
    );
    assert_eq!(
        outcome.outputs,
        vec!["第一步完成".to_string(), "第二步完成".to_string()]
    );
}

// ---------------------------------------------------------------- api()

fn api_catalog() -> ScriptCatalog {
    let tool =
        |name: &str, description: &str, parameters: Value, namespace: Option<&str>| ScriptTool {
            name: name.into(),
            description: description.into(),
            parameters,
            namespace: namespace.map(Into::into),
        };
    let mut tools = vec![
        tool(
            "read",
            "读取本地文件内容。图片也能读。",
            json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
            None,
        ),
        tool(
            "mcp__git-hub__get_me",
            "Get details of the authenticated GitHub user. Use this when a request is about the user's own profile.",
            json!({ "type": "object", "properties": {} }),
            Some("mcp__git-hub"),
        ),
        tool(
            "mcp__git-hub__create_issue",
            "Create a new issue in a GitHub repository. Requires push access when labels are set.\n\nExtra details here.",
            json!({
                "type": "object",
                "properties": {
                    "owner": { "type": "string", "description": "Repository owner" },
                    "repo": { "type": "string", "description": "Repository name" },
                    "title": { "type": "string" },
                    "body": { "type": ["string", "null"], "description": "x".repeat(300) },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "state": { "type": "string", "enum": ["open", "closed"], "default": "open" },
                    "milestone": { "anyOf": [{ "type": "string" }, { "type": "number" }] },
                    "assignee": { "$ref": "#/$defs/user" },
                    "meta": {
                        "type": "object",
                        "properties": {
                            "a": { "type": "object", "properties": { "b": { "type": "object", "properties": { "c": { "type": "string" } } } } }
                        },
                        "additionalProperties": { "type": "integer" }
                    }
                },
                "required": ["owner", "repo", "title"],
                "$defs": {
                    "user": { "type": "object", "properties": { "login": { "type": "string" }, "id": { "type": "integer" } }, "required": ["login"] }
                }
            }),
            Some("mcp__git-hub"),
        ),
        tool(
            "mcp__git-hub__list_issues",
            "List issues in a repository.",
            json!({ "type": "object", "properties": { "owner": { "type": "string" }, "repo": { "type": "string" } }, "required": ["owner", "repo"] }),
            Some("mcp__git-hub"),
        ),
        tool(
            "mcp__notes__get_me",
            "Who owns this notes vault",
            json!({ "type": "object" }),
            Some("mcp__notes"),
        ),
        tool(
            "mcp__notes__find_notes",
            "Find personal notes by query.",
            json!({ "type": "object", "properties": { "query": { "type": "string" }, "limit": { "type": "integer" } }, "required": ["query"] }),
            Some("mcp__notes"),
        ),
    ];
    for i in 0..60 {
        tools.push(tool(
            &format!("mcp__grafana__search_dashboards_{i}"),
            &format!("Search Grafana dashboards in folder {i}. Returns titles, uids and urls for every dashboard that matches the given query string."),
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Text to match against dashboard titles" },
                    "tag": { "type": "array", "items": { "type": "string" }, "description": "Only dashboards carrying all these tags" },
                    "limit": { "type": "integer", "description": "Maximum number of results" }
                }
            }),
            Some("mcp__grafana"),
        ));
    }
    ScriptCatalog {
        tools,
        namespaces: vec![
            ToolNamespace {
                name: "mcp__git-hub".into(),
                server: "git-hub".into(),
                description: Some("GitHub 仓库、issue 与 PR".into()),
                instructions: Some("先用 get_me 确认身份。".into()),
            },
            ToolNamespace {
                name: "mcp__notes".into(),
                server: "notes".into(),
                description: None,
                instructions: Some("Personal notes vault\nSecond line of instructions.".into()),
            },
            ToolNamespace {
                name: "mcp__grafana".into(),
                server: "grafana".into(),
                description: Some("Grafana 看板".into()),
                instructions: None,
            },
        ],
    }
}

async fn run_api(code: &str) -> ScriptOutcome {
    let catalog = api_catalog();
    let names: Vec<String> = catalog.tools.iter().map(|t| t.name.clone()).collect();
    Worker::in_process()
        .run(code, &names, &catalog, TIMEOUT, |_, _| async {
            Err(String::new())
        })
        .await
}

/// 服务名的各种写法都认，交回该服务所有工具的精简 TS 签名：描述只留第一句（后面还有标 …）、参数说明
/// 截到 120 字、必填在前、enum / anyOf / 可空 / $ref / additionalProperties 都渲染成 TS 类型，不给原始 schema。
#[tokio::test]
async fn api_renders_a_namespace_as_compact_typescript() {
    let outcome = run_api(
        r#"
const a = await api("GitHub");
text(a);
text(String(a === await api("mcp__git_hub") && a === await api("git-hub") && a === await api("mcp__git-hub") && a === await api({ namespace: "github" })));
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    let ns = &outcome.outputs[0];
    assert_eq!(outcome.outputs[1], "true", "写法不同，结果一样");
    assert!(
        ns.starts_with("// mcp__git_hub（服务器 git-hub）：GitHub 仓库、issue 与 PR，3 个工具\n// 先用 get_me 确认身份。\n"),
        "{ns}"
    );
    assert!(
        ns.contains(
            "/** Get details of the authenticated GitHub user. … */\ntools.mcp__git_hub__get_me()\n"
        ),
        "{ns}"
    );
    assert!(
        ns.contains("/** Create a new issue in a GitHub repository. … */"),
        "{ns}"
    );
    assert!(!ns.contains("Extra details"), "只留第一句：{ns}");
    assert!(
        ns.contains("tools.mcp__git_hub__create_issue(args: {\n  /** Repository owner */\n  owner: string;\n  /** Repository name */\n  repo: string;\n  title: string;\n"),
        "必填在前、带参数说明：{ns}"
    );
    assert!(
        ns.contains("  assignee?: { login: string; id?: number };\n"),
        "$ref 解开：{ns}"
    );
    assert!(ns.contains("  body?: string | null;\n"), "可空：{ns}");
    assert!(ns.contains("  labels?: string[];\n"), "{ns}");
    assert!(
        ns.contains("  meta?: { a?: { b?: object }; [key: string]: number };\n"),
        "嵌套深度上限与 additionalProperties：{ns}"
    );
    assert!(
        ns.contains("  milestone?: string | number;\n"),
        "anyOf：{ns}"
    );
    assert!(
        ns.contains("  /** (默认 \"open\") */\n  state?: \"open\" | \"closed\";\n"),
        "enum 与默认值：{ns}"
    );
    let note = ns.lines().find(|line| line.contains("xxxx")).unwrap();
    assert_eq!(
        note.trim()
            .trim_start_matches("/** ")
            .trim_end_matches(" */")
            .chars()
            .count(),
        120,
        "{note}"
    );
    assert!(note.contains("x…"), "{note}");
    assert!(
        ns.contains("tools.mcp__git_hub__list_issues(args: { owner: string; repo: string })"),
        "短对象写成一行：{ns}"
    );
    assert!(!ns.contains("\"type\""), "不给原始 JSON Schema：{ns}");
}

/// 工具名：全名（原名 / 标识符 / 大小写与分隔符不同）、服务.短名、服务__短名 都给完整描述加签名；短名同名的
/// 都列出来（最多 5 个）。
#[tokio::test]
async fn api_finds_a_tool_by_any_spelling_with_its_whole_description() {
    let outcome = run_api(
        r#"
const full = await api("mcp__git_hub__create_issue");
text(full);
const same = [
  "mcp__git-hub__create_issue", "MCP__GIT_HUB__CREATE_ISSUE", "github.create_issue",
  "git_hub.createIssue", "git_hub__create_issue",
].map((name) => api(name) === full);
text(same.join(","));
text(await api("get_me"));
text(await api("read"));
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    let full = &outcome.outputs[0];
    assert!(
        full.starts_with("// mcp__git_hub\n/**\n * Create a new issue in a GitHub repository. Requires push access when labels are set.\n *\n * Extra details here.\n */\ntools.mcp__git_hub__create_issue(args: {\n"),
        "{full}"
    );
    assert_eq!(outcome.outputs[1], "true,true,true,true,true");
    let short = &outcome.outputs[2];
    assert!(short.starts_with("// 叫 get_me 的工具有 2 个\n"), "{short}");
    assert!(
        short.contains("Use this when a request is about the user's own profile."),
        "完整描述：{short}"
    );
    assert!(
        short.contains("tools.mcp__git_hub__get_me()")
            && short.contains("tools.mcp__notes__get_me()"),
        "{short}"
    );
    assert_eq!(
        outcome.outputs[3],
        "/** 读取本地文件内容。图片也能读。 */\ntools.read(args: { path: string })"
    );
}

/// { query, namespace?, limit? }：默认 6 个，前两个给签名（600 字以内的描述整段给），其余每个一行；
/// 限定的服务小到能整体显示就直接给整个服务。其他字符串当查询。
#[tokio::test]
async fn api_query_returns_signatures_for_the_best_hits_and_lines_for_the_rest() {
    let outcome = run_api(
        r#"
text(await api({ query: "dashboard tags" }));
text(await api({ query: "dashboard", limit: 3 }));
text(String(await api({ query: "anything", namespace: "Notes" }) === await api("notes")));
text(await api({ query: "dashboard folder 7", namespace: "grafana", limit: 2 }));
text(await api("search grafana dashboards"));
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    let hits = &outcome.outputs[0];
    assert!(
        hits.starts_with("// 「dashboard tags」最相关的 6 个\n"),
        "{hits}"
    );
    assert_eq!(hits.matches("(args?: {").count(), 2, "前两个给签名：{hits}");
    assert!(
        hits.contains("/** Search Grafana dashboards in folder 0. Returns titles, uids and urls for every dashboard that matches the given query string. */"),
        "600 字以内整段：{hits}"
    );
    let lines: Vec<&str> = hits.lines().filter(|line| line.contains(" — ")).collect();
    assert_eq!(lines.len(), 4, "其余每个一行：{hits}");
    assert!(
        lines[0].ends_with("Search Grafana dashboards in folder 2. …"),
        "{hits}"
    );
    assert!(
        outcome.outputs[1].starts_with("// 「dashboard」最相关的 3 个\n"),
        "{}",
        outcome.outputs[1]
    );
    assert_eq!(outcome.outputs[2], "true", "小服务直接整体返回");
    let scoped = &outcome.outputs[3];
    assert!(
        scoped.starts_with("// 「dashboard folder 7」最相关的 2 个（mcp__grafana）\n"),
        "大服务按查询搜：{scoped}"
    );
    assert!(
        scoped.contains("tools.mcp__grafana__search_dashboards_7("),
        "{scoped}"
    );
    assert!(
        outcome.outputs[4].starts_with("// 「search grafana dashboards」最相关的 6 个\n"),
        "{}",
        outcome.outputs[4]
    );
}

/// 服务全部签名超过约 6000 字符时只列工具名（带第一句），并提示怎么看签名。
#[tokio::test]
async fn api_lists_only_names_when_a_namespace_is_too_large() {
    let outcome = run_api(r#"text(await api("grafana"));"#).await;
    assert_eq!(outcome.error, None);
    let ns = &outcome.outputs[0];
    assert!(ns.len() <= 6000, "{}", ns.len());
    assert!(
        ns.starts_with("// mcp__grafana：Grafana 看板，60 个工具\n// 签名太长（"),
        "{ns}"
    );
    assert!(
        ns.contains(
            "只列工具名；用 api(\"工具名\") 或 api({ query, namespace: \"mcp__grafana\" }) 看签名"
        ),
        "{ns}"
    );
    assert!(!ns.contains("(args"), "{ns}");
    assert_eq!(
        ns.matches("tools.mcp__grafana__search_dashboards_").count(),
        60,
        "{ns}"
    );
}

/// 多个参数一次查，结果用空行连起来；不传参数给服务总览。
#[tokio::test]
async fn api_answers_several_lookups_at_once_and_gives_an_overview_without_arguments() {
    let outcome = run_api(
        r#"
text(String(await api("notes", { query: "create issue", limit: 1 }) === (await api("notes")) + "\n\n" + (await api({ query: "create issue", limit: 1 }))));
text(await api());
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs[0], "true");
    assert_eq!(
        outcome.outputs[1],
        "// api(\"服务名\") 看签名，api({ query }) 按功能搜\n\
         mcp__git_hub — GitHub 仓库、issue 与 PR（3 个工具）\n\
         mcp__notes — Personal notes vault（2 个工具）\n\
         mcp__grafana — Grafana 看板（60 个工具）\n\
         内置：read"
    );
}

/// 不认识的名字给提示（最接近的工具、已接入的服务），不抛错；参数类型不对才抛 ToolError。
#[tokio::test]
async fn api_explains_unknown_names_and_rejects_bad_arguments() {
    let outcome = run_api(
        r#"
text(await api("zzqqxx"));
text(await api("mcp__notes__find_note"));
text(await api({ namespace: "jira" }));
text(await api({ query: "x", namespace: "jira" }));
for (const bad of [42, ["notes"], { limit: 3 }, { query: "x", limit: 0 }, { query: 1 }]) {
  try { api(bad); text("没抛"); } catch (e) { text(e.name + "：" + e.message); }
}
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    let services = "已接入的服务：mcp__git_hub、mcp__notes、mcp__grafana";
    assert_eq!(
        outcome.outputs[0],
        format!("// 没有叫 zzqqxx 的服务或工具，也搜不到相关的；{services}")
    );
    let near = &outcome.outputs[1];
    assert!(
        near.starts_with("// 没有叫 mcp__notes__find_note 的服务或工具，下面是按它搜到的"),
        "{near}"
    );
    assert!(near.contains("tools.mcp__notes__find_notes("), "{near}");
    assert_eq!(
        outcome.outputs[2],
        format!("// 没有叫 jira 的服务；{services}")
    );
    assert_eq!(
        outcome.outputs[3],
        format!("// 没有叫 jira 的服务；{services}")
    );
    for bad in &outcome.outputs[4..] {
        assert!(bad.starts_with("ToolError：api("), "{bad}");
    }
    assert_eq!(outcome.outputs.len(), 9);
}

/// 旧的发现函数照旧（兼容旧脚本）。
#[tokio::test]
async fn api_leaves_the_old_discovery_functions_alone() {
    let outcome = run_api(
        r#"
text(describeTool("mcp__git_hub__list_issues").parameters.required);
text(describeNamespace("notes").tools);
text(searchTools("notes", 1)[0].name);
text(String(ALL_TOOLS.length));
"#,
    )
    .await;
    assert_eq!(outcome.error, None);
    assert!(outcome.outputs[0].contains("\"owner\""));
    assert!(outcome.outputs[1].contains("mcp__notes__find_notes"));
    assert_eq!(outcome.outputs[2], "mcp__notes__find_notes");
    assert_eq!(outcome.outputs[3], "66");
}

#[cfg(target_os = "linux")]
#[test]
fn current_exe_uses_proc_self_exe_on_linux() {
    let expected = std::path::Path::new("/proc/self/exe");
    assert_eq!(self_exe_path().unwrap(), expected);
    assert_eq!(Worker::current_exe().unwrap().exe_path(), Some(expected));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn current_exe_uses_env_current_exe_off_linux() {
    let expected = std::env::current_exe().unwrap();
    assert_eq!(self_exe_path().unwrap(), expected);
    assert_eq!(
        Worker::current_exe().unwrap().exe_path(),
        Some(expected.as_path())
    );
}

#[tokio::test]
async fn text_of_a_tool_result_prints_only_its_text_and_marks_a_failure() {
    let outcome = Worker::in_process()
        .run(
            r#"
const ok = await tools.read({ path: "a" });
const bad = await tools.read({ path: "b" });
text(ok);
text(bad);
text({ status: "completed", text: "x", result: null, extra: 1 });
text({ status: "failed", text: "exit=1\n", result: { exit_code: 1, timed_out: false } });
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, args| async move {
                Ok(if args["path"] == "a" {
                    json!({ "status": "completed", "text": "正文", "result": { "text": "正文" } })
                } else {
                    json!({ "status": "failed", "text": "b 不存在", "result": null })
                })
            },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs[0], "正文");
    assert_eq!(outcome.outputs[1], "[失败] b 不存在");
    assert!(
        outcome.outputs[2].contains("\"extra\": 1"),
        "别的对象照旧打 JSON"
    );
    assert_eq!(outcome.outputs[3], "exit=1\n", "bash 非零退出不标失败");
}

// ---------------------------------------------------------------- store / load

async fn run_with_store(code: &str, saved: &[(&str, &str)]) -> ScriptOutcome {
    let saved = saved
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    Worker::in_process()
        .with_store(saved)
        .run(
            code,
            &[],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, _| async { Err("本测试不调工具".to_string()) },
        )
        .await
}

fn writes(pairs: &[(&str, Option<&str>)]) -> std::collections::BTreeMap<String, Option<String>> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.map(str::to_string)))
        .collect()
}

#[tokio::test]
async fn store_hands_back_the_last_write_per_key_and_load_sees_saved_values() {
    let outcome = run_with_store(
        r#"
text(load("runs"));
store("runs", load("runs") + 1);
store("runs", load("runs") + 1);
store("ids", [1, 2]);
store("gone", undefined);
text(load("runs"));
text(load("missing") === undefined ? "missing" : "?");
"#,
        &[("runs", "1"), ("gone", "\"x\"")],
    )
    .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["1", "3", "missing"]);
    assert_eq!(
        outcome.store_writes,
        writes(&[("runs", Some("3")), ("ids", Some("[1,2]")), ("gone", None)])
    );
}

#[tokio::test]
async fn load_returns_a_copy_that_does_not_change_the_store() {
    let outcome = run(
        r#"
store("o", { a: [1] });
const o = load("o");
o.a.push(2);
text(load("o"));
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["{\n  \"a\": [\n    1\n  ]\n}"]);
    assert_eq!(outcome.store_writes, writes(&[("o", Some("{\"a\":[1]}"))]));
}

#[tokio::test]
async fn a_failing_script_hands_back_no_writes() {
    let outcome = run(r#"store("a", 1); throw new Error("boom");"#, &[]).await;
    assert!(outcome.error.unwrap().contains("boom"));
    assert!(outcome.store_writes.is_empty());
}

#[tokio::test]
async fn store_keys_must_be_strings_and_values_json_serializable() {
    let outcome = run(
        r#"
const seen = [];
for (const f of [
  () => store(1, "x"),
  () => load(1),
  () => store("f", () => 1),
  () => store("b", 10n),
  () => { const o = {}; o.o = o; store("c", o); },
]) {
  try { f(); seen.push("ok"); } catch (e) { seen.push(e.name + ": " + e.message); }
}
text(seen.join("\n"));
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    let lines: Vec<&str> = outcome.outputs[0].lines().collect();
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[0], "TypeError: store() 的 key 要是字符串");
    assert_eq!(lines[1], "TypeError: load() 的 key 要是字符串");
    for line in &lines[2..] {
        assert!(line.starts_with("TypeError: store(\""), "{line}");
        assert!(line.contains("不能序列化成 JSON"), "{line}");
    }
    assert!(outcome.store_writes.is_empty());
}

#[tokio::test]
async fn oversized_values_and_a_full_store_throw_range_errors_with_the_hint() {
    let outcome = run(
        r#"
const out = [];
try { store("big", "x".repeat(262144)); } catch (e) { out.push(e.name + ": " + e.message); }
store("fits", "x".repeat(262142));
text(out.join("\n"));
"#,
        &[],
    )
    .await;
    assert_eq!(outcome.error, None);
    let message = &outcome.outputs[0];
    assert!(
        message.starts_with(
            "RangeError: store(\"big\") 的值有 262146 个字符的 JSON，超过单值上限 262144。"
        ),
        "{message}"
    );
    assert!(
        message.ends_with("store 只放 ID、摘要这类小状态；大数据留在变量里或用工具写进文件"),
        "{message}"
    );
    assert_eq!(outcome.store_writes.len(), 1);

    // 已存的加上新写的超过 1Mi：抛，前面成功的写入照样交回。
    // 4 个各 1 + 262000 字符：合计 1048004，离 1Mi 还剩 572。
    let saved = "x".repeat(262000 - 2);
    let saved = format!("\"{saved}\"");
    let outcome = run_with_store(
        r#"
store("a", 1);
try { store("e", "y".repeat(1000)); } catch (e) { text(e.name + ": " + e.message); }
store("b", undefined);
store("e", "y".repeat(1000));
"#,
        &[("b", &saved), ("c", &saved), ("d", &saved), ("f", &saved)],
    )
    .await;
    assert_eq!(outcome.error, None);
    assert!(
        outcome.outputs[0].starts_with("RangeError: store 满了"),
        "{:?}",
        outcome.outputs
    );
    assert!(outcome.outputs[0].contains("store(key, undefined)"));
    assert_eq!(outcome.store_writes.len(), 3);
}

#[tokio::test]
async fn a_stored_function_source_comes_back_through_eval() {
    // pi 的用法：存一段函数源码，下一段脚本 eval(load(..)) 取出来调用；djs 的 eval 是间接 eval（全局作用域）。
    let first = run(
        r#"store("twice", "(async (n) => { const r = await tools.read({ path: String(n) }); return r.text + r.text; })");"#,
        &[],
    )
    .await;
    assert_eq!(first.error, None);
    let source = first.store_writes["twice"].clone().unwrap();
    let outcome = Worker::in_process()
        .with_store([("twice".to_string(), source)].into())
        .run(
            r#"
const twice = eval(load("twice"));
text(await twice(7));
const add = new Function("a", "b", "return a + b");
text(add(1, 2));
"#,
            &["read".to_string()],
            &ScriptCatalog::default(),
            TIMEOUT,
            |_, args| async move { Ok(json!({ "status": "completed", "text": args["path"] })) },
        )
        .await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.outputs, vec!["77", "3"]);
}

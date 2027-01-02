//! codemode 嵌套调用（设计 §4.7、§5、§12.4；`docs/codemode.md` §7；pi-durable spec §7.3、§7.6）：
//! 外层是一个 `komo.tool` 任务，脚本里的每个子调用是它名下 `kind: "nested"` 的工具任务，结果写进
//! `komo.nested` 的成员而不是 transcript。脚本跑在进程内的 djs worker 上（真引擎，同一套协议）；
//! 真 `komo __codemode-worker` 子进程的端到端在 `crates/komo/tests/codemode_nested.rs`。
//! 用真时钟：worker 在另一个线程里算，暂停的时钟会在它算的时候空转着把超时跳过去。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::{Storage, TaskOutcome, TaskRecord, TaskState};
use komo_kernel::traits::Tool;
use komo_kernel::types::plan::Operation;
use serde_json::json;
use tokio::sync::Notify;

use super::super::SubmissionDraft;
use super::super::hooks::{AgentHooks, HookError};
use super::support::*;
use crate::durable::tests::support::Log;
use komo_tools::codemode::Worker;
use komo_tools::tools::codemode::CodemodeTool;

/// 有副作用的 MCP 工具（脚本里放行，中断后不重做）。
fn mcp_writer(name: &'static str, log: &Log) -> TestTool {
    TestTool {
        operation: Operation::McpCall {
            server: "demo".into(),
            tool: name.into(),
            read_only: false,
        },
        ..TestTool::writer(name, log)
    }
}

/// 装上 codemode 与这些工具，worker 是进程内的。
fn setup(world: &World, tools: Vec<Arc<dyn Tool>>) {
    world
        .harness
        .deps()
        .set_codemode(Some(Worker::in_process()));
    let mut all: Vec<Arc<dyn Tool>> = vec![Arc::new(CodemodeTool::new())];
    all.extend(tools);
    world.hooks.set_tools(all);
}

/// 模型这一轮要的就是这段脚本，之后一句话收尾。
fn script_round(world: &World, code: &str) {
    world.script.calls(&[(
        "m1",
        "codemode",
        json!({ "description": "测试脚本", "code": code }),
    )]);
    world.script.reply("ok");
}

fn outer(tasks: &[TaskRecord]) -> &TaskRecord {
    tasks
        .iter()
        .find(|task| task.input["kind"] == "model")
        .expect("the codemode call's own task")
}

/// 外层名下的嵌套任务，按 ID（= 创建次序，也就是脚本里的调用次序）。
fn nested(tasks: &[TaskRecord]) -> Vec<&TaskRecord> {
    let mut found: Vec<&TaskRecord> = tasks
        .iter()
        .filter(|task| task.input["kind"] == "nested")
        .collect();
    found.sort_by_key(|task| task.id);
    found
}

fn outcome_of(task: &TaskRecord) -> &TaskOutcome {
    match &task.state {
        TaskState::Terminal { outcome } => outcome,
        other => panic!("task {} should be terminal, got {other:?}", task.id),
    }
}

fn completed(task: &TaskRecord) -> bool {
    matches!(outcome_of(task), TaskOutcome::Completed { .. })
}

/// 结果 entry 的 `data.status` 与给模型的文字。
async fn only_result(world: &World) -> (String, String) {
    let entries = world.entries_of("komo.tool-result").await;
    assert_eq!(
        entries.len(),
        1,
        "only the codemode call's result is in the transcript"
    );
    let entry = &entries[0];
    (
        entry.data.as_ref().unwrap()["status"]
            .as_str()
            .unwrap()
            .to_owned(),
        text_of(&entry.model.as_ref().unwrap()[0]),
    )
}

/// 设计 §4.7 / pi spec §7.6：脚本两次子调用都成功，只有脚本的输出回到模型；每个子调用是外层名下
/// 的一个嵌套任务（自己的任务 ID、自己的输出目录），不进 transcript。
#[tokio::test]
async fn a_script_with_two_sub_calls_returns_only_its_text_and_leaves_one_nested_task_per_call() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    let grep = Arc::new(TestTool::reader("grep", &world.log).with_stdout("stdout of grep"));
    setup(&world, vec![read.clone(), grep.clone()]);
    script_round(
        &world,
        "const a = await tools.read({ path: 'a.txt' });\nconst b = await tools.grep({ pattern: 'x' });\ntext(a.text + ' | ' + b.text);",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed");
    // `grep` 写了 stdout：脚本拿到的是完整 stdout，不是预览。
    assert!(view.contains("read output | stdout of grep"), "{view}");
    // 两次顺利的调用：末尾不附调用摘要，外层也没有抬头（快、成功、没截断）。
    assert!(!view.contains("调用了"), "{view}");
    assert!(!view.contains("[codemode ·"), "{view}");
    assert_eq!((read.runs(), grep.runs()), (1, 1));

    let tasks = world.tasks("komo.tool").await;
    let outer = outer(&tasks);
    let children = nested(&tasks);
    assert_eq!(children.len(), 2);
    for (child, key, name) in [(children[0], "c1", "read"), (children[1], "c2", "grep")] {
        // 嵌套任务是 conversation 名下的后台任务（脚本让出之后外层已经结算，还要接着建），
        // 靠 input.parent 与 document 归到外层。
        assert_eq!(child.owner, None, "not owned by the codemode task");
        assert!(child.background);
        assert_eq!(child.input["parent"], outer.id.get());
        assert_eq!(child.input["key"], key);
        assert_eq!(child.input["name"], name);
        assert_eq!(child.input["callId"], format!("m1/{key}"));
        assert!(completed(child), "{:?}", child.state);
    }
    assert!(completed(outer));
    // 模型只看见外层那一个调用，请求里没有嵌套调用的痕迹。
    let second = outline(&world.script.requests()[1]);
    assert_eq!(
        &second[..4],
        [
            "system",
            "user: go",
            "assistant calls codemode(m1)",
            "result(m1)"
        ]
    );
    assert_eq!(second.len(), 5);
    assert!(second[4].starts_with("user: [komo] turn 1 |"), "{second:?}");
    engine.close().await.unwrap();
}

/// `docs/lean.md` §2.1：脚本不重放。在第二个（unsafe、对外）子调用执行中重启——它不重做，脚本也不接着
/// 跑；结果是"已中断"，带已执行的子调用清单，对外的标 `← 对外`。
#[tokio::test]
async fn a_restart_during_an_unsafe_sub_call_interrupts_the_script_and_lists_what_ran() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    let bump = Arc::new(TestTool {
        outward: true,
        ..mcp_writer("mcp__demo__bump", &world.log).hanging_first(1)
    });
    let after = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read.clone(), bump.clone(), after.clone()]);
    script_round(
        &world,
        "const a = await tools.read({ path: 'a.txt' });\nconst b = await tools.mcp__demo__bump({ n: 1 });\nawait tools.grep({ pattern: 'x' });\ntext('unreachable');",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.until_log("start mcp__demo__bump #1").await;

    let engine = world.restart(engine).await;
    world.harness.wait(&engine, id).await.unwrap();

    assert_eq!(read.runs(), 1);
    assert_eq!(bump.runs(), 1, "the unsafe call is not run a second time");
    assert_eq!(
        after.runs(),
        0,
        "the script is not replayed past the interruption"
    );
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain");
    assert!(view.contains("脚本已中断"), "{view}");
    assert!(
        view.contains(r#"- c1 read({"path":"a.txt"}) → 完成"#),
        "{view}"
    );
    assert!(
        view.contains(r#"- c2 mcp__demo__bump({"n":1}) ← 对外 → 结果不明"#),
        "{view}"
    );
    assert!(!view.contains("grep"), "{view}");
    assert!(!view.contains("unreachable"), "{view}");
    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children.len(), 2, "the call after it was never admitted");
    assert!(completed(children[0]));
    assert!(matches!(
        outcome_of(children[1]),
        TaskOutcome::Failed { .. }
    ));
    engine.close().await.unwrap();
}

/// `docs/codemode.md` §5：`atools` 的调用是同时在跑的嵌套任务——第二个跑完时第一个还卡在闸门上；
/// 序号仍按脚本里发出的顺序，结果按参数顺序回到脚本。
#[tokio::test]
async fn atools_calls_run_as_concurrent_nested_tasks_keyed_in_script_order() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&gate));
    let grep = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read.clone(), grep.clone()]);
    script_round(
        &world,
        "const [a, b] = await Promise.all([tools.read({ path: 'a' }), tools.grep({ pattern: 'x' })]);\n\
         text(a.text + ' | ' + b.text);",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.until_log("start read #1").await;
    world.until_log("finish grep #1").await;
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed");
    assert!(view.contains("read output | grep output"), "{view}");
    assert!(!view.contains("调用了"), "两次顺利的调用不附摘要：{view}");
    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children.len(), 2);
    for (child, key, name) in [(children[0], "c1", "read"), (children[1], "c2", "grep")] {
        assert_eq!(child.input["key"], key);
        assert_eq!(child.input["name"], name);
        assert!(completed(child), "{:?}", child.state);
    }
    engine.close().await.unwrap();
}

/// 设计 §12.4「取消」：外层被 abort 时，名下正在跑的嵌套任务自底向上 abort，各自的 abort handler
/// 写 `aborted` 结果；外层随后收尾。
#[tokio::test]
async fn aborting_the_outer_task_aborts_the_running_nested_task_first() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log).hanging_first(1));
    setup(&world, vec![read.clone()]);
    script_round(
        &world,
        "await tools.read({ path: 'a' });\ntext('unreachable');",
    );
    let engine = world.open().await;
    let _id = world.submit(&engine, "go").await;
    world.until_log("start read #1").await;

    let tasks = world.tasks("komo.tool").await;
    let outer_id = outer(&tasks).id;
    engine.abort_task(outer_id).await.unwrap();
    let outer_record = engine.wait_for_task(outer_id).await.unwrap();

    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children.len(), 1);
    assert!(
        matches!(outcome_of(children[0]), TaskOutcome::Aborted { .. }),
        "{:?}",
        children[0].state
    );
    assert!(matches!(
        outer_record.state,
        TaskState::Terminal {
            outcome: TaskOutcome::Aborted { .. }
        }
    ));
    assert!(
        children[0].ended_at <= outer_record.ended_at,
        "the nested task settles before its owner"
    );
    assert_eq!(read.runs(), 1);
    engine.close().await.unwrap();
}

/// 子调用走和顶层调用同样的能力面检查：热重载把工具撤出能力面之后，脚本里再调它得到的是
/// "脚本里不能调"，工具没有被 prepare 或执行；脚本接住这个 `ToolError` 继续往下走。
#[tokio::test]
async fn a_sub_call_to_a_tool_the_surface_no_longer_allows_is_refused_and_the_script_goes_on() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&gate));
    let grep = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read.clone(), grep.clone()]);
    script_round(
        &world,
        "await tools.read({ path: 'a' });\ntry {\n  await tools.grep({ pattern: 'x' });\n} catch (e) {\n  if (e instanceof ToolError) text('refused: ' + e.message);\n}",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.until_log("start read #1").await;
    // 第一个调用还没返回：能力面收窄，grep 不在了。
    world.hooks.set_surface(Some(vec!["codemode", "read"]));
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed");
    assert!(view.contains("refused: 脚本里不能调 grep"), "{view}");
    assert_eq!(grep.prepares.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(grep.runs(), 0);
    let tasks = world.tasks("komo.tool").await;
    assert!(
        nested(&tasks).iter().all(|task| completed(task)),
        "a refused call is a settled nested task, not a hanging one"
    );
    engine.close().await.unwrap();
}

/// TUI 画子调用靠外层 `output.json` 里的 `result.calls`（`docs/codemode-bash.md` §3.5）：每个子调用带
/// 收窄过的参数、成败与原因，界面用 `calls_of` 读成和直播帧同一种视图。模型看到的仍只有脚本输出。
#[tokio::test]
async fn the_outer_result_lists_each_sub_call_with_bounded_args_and_its_failure() {
    use komo_kernel::protocol::nested::calls_of;
    use komo_kernel::traits::ToolOutputStore;
    use komo_kernel::types::refs::OutputRef;
    use komo_kernel::types::status::ToolCallState;
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    let grep = Arc::new(TestTool::reader("grep", &world.log).failing_prepare("bad pattern"));
    setup(&world, vec![read, grep]);
    script_round(
        &world,
        "await tools.read({ path: 'a'.repeat(300) });\ntry {\n  await tools.grep({ pattern: 'x' });\n} catch (e) {\n  if (!(e instanceof ToolError)) throw e;\n}\ntext('done');",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed");
    assert!(
        !view.contains("bad pattern"),
        "sub-call errors stay out of the model view: {view}"
    );
    let entries = world.entries_of("komo.tool-result").await;
    let output: OutputRef =
        serde_json::from_value(entries[0].data.as_ref().unwrap()["output"].clone()).unwrap();
    let body = world.mem.open(&output).await.unwrap().body;
    let calls = calls_of(&body.result).expect("result.calls");
    assert_eq!(calls.len(), 2, "{:?}", body.result);
    assert_eq!(calls[0].tool, "read");
    assert_eq!(calls[0].state, ToolCallState::Completed);
    let path = calls[0].args["path"].as_str().unwrap();
    assert!(path.chars().count() < 300, "arguments are bounded: {path}");
    assert_eq!(calls[1].tool, "grep");
    assert_eq!(calls[1].args, json!({ "pattern": "x" }));
    assert_eq!(calls[1].state, ToolCallState::Failed);
    assert!(
        calls[1]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("bad pattern")),
        "{:?}",
        calls[1]
    );
    engine.close().await.unwrap();
}

/// 照 pi：计划是 WriteFile 的工具（write / edit）在脚本里照常执行；只认 prepare 交出的计划，名字绕不过去——
/// 计划是读写文件、bash、MCP 之外的操作（这里是 MemoryChange）在 prepare 之后被拒、不执行。
#[tokio::test]
async fn a_file_write_inside_a_script_runs_but_other_operations_are_refused_after_prepare() {
    let world = World::new();
    let mutate = Arc::new(TestTool {
        operation: Operation::WriteFile,
        ..TestTool::writer("mutate", &world.log)
    });
    let remember = Arc::new(TestTool {
        operation: Operation::MemoryChange,
        ..TestTool::writer("remember", &world.log)
    });
    setup(&world, vec![mutate.clone(), remember.clone()]);
    script_round(
        &world,
        "text((await tools.mutate()).status);\ntry {\n  await tools.remember();\n} catch (e) {\n  if (e instanceof ToolError) text('refused: ' + e.message);\n}",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (_, view) = only_result(&world).await;
    assert!(view.contains("completed"), "{view}");
    assert!(
        view.contains("remember 不是读写文件、bash 或 MCP；脚本里不支持此操作"),
        "{view}"
    );
    assert_eq!(mutate.runs(), 1);
    assert_eq!(remember.runs(), 0);
    engine.close().await.unwrap();
}

/// 没接 worker 的 Gateway：codemode 调用以失败结果收场，不建任何嵌套任务。
#[tokio::test]
async fn without_a_worker_the_call_fails_and_creates_no_nested_task() {
    let world = World::new();
    setup(&world, vec![Arc::new(TestTool::reader("read", &world.log))]);
    world.harness.deps().set_codemode(None);
    script_round(&world, "text('x')");
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "failed");
    assert!(view.contains("没有接 codemode"), "{view}");
    assert!(nested(&world.tasks("komo.tool").await).is_empty());
    engine.close().await.unwrap();
}

/// worker 起不来（可执行文件不在）：同旧路径，脚本没有运行，失败结果带原因。
#[tokio::test]
async fn a_worker_that_cannot_start_is_a_failed_result() {
    let world = World::new();
    setup(&world, vec![Arc::new(TestTool::reader("read", &world.log))]);
    world
        .harness
        .deps()
        .set_codemode(Some(Worker::exe("/nonexistent/komo")));
    script_round(&world, "text('x')");
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "failed");
    assert!(view.contains("脚本进程起不来"), "{view}");
    engine.close().await.unwrap();
}

/// 模型这一轮要的是这段脚本（带 `timeout_s`），之后一句话收尾。
fn script_round_with(world: &World, code: &str, timeout_s: u64) {
    world.script.calls(&[(
        "m1",
        "codemode",
        json!({ "description": "测试脚本", "code": code, "timeout_s": timeout_s }),
    )]);
    world.script.reply("ok");
}

/// `docs/lean.md` §2.1：到点杀脚本，在跑的子调用被收掉；结果是失败而不是结果不明，带被杀之前
/// `text()` 出来的、`[killed after Ns]` 与"交给 worker"的提示；不转后台。
#[tokio::test]
async fn a_script_timeout_kills_the_in_flight_call_and_hands_back_the_output_so_far() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log).hanging_first(1));
    setup(&world, vec![read.clone()]);
    script_round_with(
        &world,
        "text('第一步完成');\nawait tools.read({ path: 'a' });\ntext('unreachable');",
        1,
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "failed");
    assert!(view.contains("第一步完成"), "{view}");
    assert!(!view.contains("unreachable"), "{view}");
    assert!(view.contains("[killed after 1s]"), "{view}");
    assert!(view.contains("到了时限 timeout_s=1"), "{view}");
    // 文案写明这个会话没写 timeout_s 时的默认值（home 会话 45 秒）。
    assert!(view.contains("没写 timeout_s 时默认 45 秒"), "{view}");
    assert!(view.contains("tools.task 的 start"), "{view}");
    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children.len(), 1);
    assert!(matches!(
        outcome_of(children[0]),
        TaskOutcome::Aborted { .. }
    ));
    engine.close().await.unwrap();
}

/// 脚本没写 `timeout_s`：默认值随会话类型，home 45 秒、worker 600 秒（子命令的时限是它加 10 秒）。
#[tokio::test]
async fn a_script_without_timeout_s_gets_the_session_types_default() {
    for (limits, expected) in [
        (super::super::hooks::ScriptLimits::home(), 55),
        (super::super::hooks::ScriptLimits::worker(), 610),
    ] {
        let world = World::new();
        let bash = Arc::new(TestTool::writer("bash", &world.log));
        setup(&world, vec![bash.clone()]);
        world.hooks.set_script_limits(limits);
        script_round(&world, "await tools.bash({ command: 'x' });");
        let engine = world.open().await;
        let id = world.submit(&engine, "go").await;
        world.harness.wait(&engine, id).await.unwrap();
        let tasks = world.tasks("komo.tool").await;
        let children = nested(&tasks);
        assert_eq!(
            children[0].input["arguments"]["timeout_secs"], expected,
            "{limits:?}"
        );
        engine.close().await.unwrap();
    }
}

/// 配置把上限压得比默认值还低时，默认值跟着降到上限，不会一开跑就被拒。
#[test]
fn the_default_script_timeout_never_exceeds_the_cap() {
    let limits = super::super::hooks::ScriptLimits::for_session(true, 300);
    assert_eq!(limits.default, Duration::from_secs(300));
    let home = super::super::hooks::ScriptLimits::for_session(false, 600);
    assert_eq!(home.default, Duration::from_secs(45));
    assert_eq!(home.max, Duration::from_secs(600));
}

/// 脚本里没写 `timeout_secs` 的 shell 命令不再各有一个 120 秒的默认值：时限是脚本的 `timeout_s`
/// 加几秒（脚本的墙钟总是先到，统一用 `[killed after Ns]` 收场）；写了的照用。
#[tokio::test]
async fn a_shell_call_without_timeout_secs_gets_the_scripts_limit_plus_slack() {
    let world = World::new();
    let bash = Arc::new(TestTool::writer("bash", &world.log));
    setup(&world, vec![bash.clone()]);
    script_round_with(
        &world,
        "await tools.bash({ command: 'x' });\nawait tools.bash({ command: 'y', timeout_secs: 5 });",
        300,
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children[0].input["arguments"]["timeout_secs"], 310);
    assert_eq!(children[1].input["arguments"]["timeout_secs"], 5);
    engine.close().await.unwrap();
}

/// 超时上限按会话类型：home 600 秒（这里压到 1 秒方便测）、worker 另一个。撞上上限的提示各说各的。
#[tokio::test]
async fn the_cap_a_script_hits_names_the_session_type_and_the_next_step() {
    let world = World::new();
    setup(
        &world,
        vec![Arc::new(
            TestTool::reader("read", &world.log).hanging_first(2),
        )],
    );
    let limits = |worker| super::super::hooks::ScriptLimits {
        default: Duration::from_secs(1),
        max: Duration::from_secs(1),
        worker,
    };

    world.hooks.set_script_limits(limits(false));
    script_round_with(&world, "await tools.read({ path: 'a' });", 1);
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (_, view) = only_result(&world).await;
    assert!(view.contains("[killed after 1s]"), "{view}");
    assert!(view.contains("超过 home 会话的上限（1 秒）"), "{view}");
    assert!(view.contains("tools.task 的 start"), "{view}");
    assert!(view.contains("tools.task 的 start"), "{view}");

    world.hooks.set_script_limits(limits(true));
    script_round_with(&world, "await tools.read({ path: 'b' });", 1);
    let id = world.submit(&engine, "again").await;
    world.harness.wait(&engine, id).await.unwrap();
    let results = world.entries_of("komo.tool-result").await;
    let view = text_of(&results[1].model.as_ref().unwrap()[0]);
    assert!(view.contains("超过 worker 会话的上限（1 秒）"), "{view}");
    assert!(view.contains("受阻"), "{view}");
    assert!(!view.contains("tools.task 的 start"), "{view}");
    engine.close().await.unwrap();
}

/// `timeout_s` 超过这个会话类型的上限：脚本不运行（不建 worker、不建嵌套任务），报错写明上限与下一步；
/// worker 会话的上限更高，同一个值在那里放行。缺 `description` 或 `timeout_s` 为 0 同样在运行前被拒。
#[tokio::test]
async fn a_timeout_beyond_the_session_cap_description_and_zero_are_refused_before_the_script_runs()
{
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    setup(&world, vec![read.clone()]);
    let engine = world.open().await;

    // home：601 > 600。
    script_round_with(&world, "await tools.read({ path: 'a' });", 601);
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    // 缺 description。
    world.script.calls(&[(
        "m2",
        "codemode",
        json!({ "code": "await tools.read({ path: 'a' });" }),
    )]);
    world.script.reply("ok");
    let id = world.submit(&engine, "no description").await;
    world.harness.wait(&engine, id).await.unwrap();
    // timeout_s = 0。
    world.script.calls(&[(
        "m3",
        "codemode",
        json!({ "description": "x", "code": "text('x')", "timeout_s": 0 }),
    )]);
    world.script.reply("ok");
    let id = world.submit(&engine, "zero").await;
    world.harness.wait(&engine, id).await.unwrap();

    let results = world.entries_of("komo.tool-result").await;
    let views: Vec<String> = results
        .iter()
        .map(|entry| text_of(&entry.model.as_ref().unwrap()[0]))
        .collect();
    assert!(
        views[0].contains("超过 home 会话的上限 600 秒"),
        "{}",
        views[0]
    );
    assert!(views[0].contains("tools.task 的 start"), "{}", views[0]);
    assert!(views[1].contains("description"), "{}", views[1]);
    assert!(views[2].contains("timeout_s 至少是 1 秒"), "{}", views[2]);
    assert_eq!(read.runs(), 0, "被拒的脚本一个子调用都没有");
    assert!(nested(&world.tasks("komo.tool").await).is_empty());

    // worker：同一个 601 放行（上限 7200）。
    world
        .hooks
        .set_script_limits(super::super::hooks::ScriptLimits::worker());
    script_round_with(
        &world,
        "text((await tools.read({ path: 'a' })).status);",
        601,
    );
    let id = world.submit(&engine, "worker").await;
    world.harness.wait(&engine, id).await.unwrap();
    let results = world.entries_of("komo.tool-result").await;
    assert!(text_of(&results[3].model.as_ref().unwrap()[0]).contains("completed"));
    engine.close().await.unwrap();
}

/// 嵌套任务被调度器写了 `faulted`（没来得及写结果）：做没做过不知道，脚本拿到的是结果不明，
/// 外层锁住后面的调用、整段 uncertain。
#[tokio::test]
async fn a_nested_task_the_scheduler_faulted_is_an_unknown_result_for_the_script() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&gate));
    let grep = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read.clone(), grep.clone()]);
    script_round(
        &world,
        "await tools.read({ path: 'a' });\nawait tools.grep({ pattern: 'x' });\ntext('unreachable');",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.until_log("start read #1").await;
    // 第二个子调用的任务问钩子要工具表时钩子坏了：任务 faulted。
    world
        .hooks
        .fail_tools_once(HookError::Failed("hook is down".into()));
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain");
    assert!(view.contains("没有正常收场"), "{view}");
    assert_eq!(grep.runs(), 0);
    let tasks = world.tasks("komo.tool").await;
    let children = nested(&tasks);
    assert_eq!(children.len(), 2);
    assert!(matches!(
        outcome_of(children[1]),
        TaskOutcome::Faulted { .. }
    ));
    engine.close().await.unwrap();
}

/// 嵌套结果随外层终结一起消失：外层结果里的 `result.calls` 才是留给模型的摘要。
#[tokio::test]
async fn nested_documents_retire_with_the_outer_task() {
    let world = World::new();
    setup(&world, vec![Arc::new(TestTool::reader("read", &world.log))]);
    script_round(&world, "await tools.read({ path: 'a' });\ntext('x');");
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let tasks = world.tasks("komo.tool").await;
    let owner = outer(&tasks).id;
    for key in ["c1"] {
        let address = super::super::nested::nested_address(owner, key);
        assert!(
            world
                .storage
                .find_document(&address)
                .await
                .unwrap()
                .is_none(),
            "the member {key} is gone once its owner is terminal"
        );
    }
    engine.close().await.unwrap();
}

async fn nested_with_pid(world: &World) -> TaskRecord {
    world
        .until(|| async {
            world
                .live()
                .await
                .nested_tools
                .as_ref()
                .is_some_and(|slots| slots.iter().any(|nested| nested.slot.pid.is_some()))
        })
        .await;
    let tasks = world.tasks("komo.tool").await;
    nested(&tasks)
        .into_iter()
        .find(|task| task.input["name"] == "bash" || task.input["name"] == "read")
        .unwrap()
        .clone()
}

async fn child_phase(world: &World, id: komo_kernel::durable::TaskId) -> serde_json::Value {
    let record = world
        .tasks("komo.tool")
        .await
        .into_iter()
        .find(|task| task.id == id)
        .unwrap();
    match record.state {
        TaskState::Running { checkpoint } | TaskState::Pending { checkpoint } => checkpoint,
        _ => serde_json::Value::Null,
    }
}

fn quick_probe(world: &World) {
    let mut settings = (*world.harness.deps().settings()).clone();
    settings.probe_interval = Duration::from_millis(20);
    world.harness.deps().set_settings(settings);
}

fn fake_child() -> komo_kernel::traits::ChildStarted {
    komo_kernel::traits::ChildStarted {
        pid: 4242,
        pgid: 4242,
        started_at_ms: 1761206400000,
    }
}

#[tokio::test]
async fn nested_live_slots_follow_admission_intent_progress_and_delivery_then_disappear() {
    use super::super::live::SlotStatus;
    use komo_kernel::durable::StorageWrite;
    let world = World::new();
    let bash_gate = Arc::new(Notify::new());
    let after_gate = Arc::new(Notify::new());
    let bash = Arc::new(
        TestTool::writer("bash", &world.log)
            .with_child(fake_child())
            .with_stdout("stream tail")
            .with_gate(&bash_gate),
    );
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&after_gate));
    setup(&world, vec![bash, read]);
    script_round(
        &world,
        "const r = await tools.bash({ command: 'test' });\nawait tools.read({ path: 'hold' });\ntext(r.text);",
    );
    let engine = world.open().await;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = seen.clone();
    engine.line().subscribe_commits(move |publication| {
        for write in &publication.writes {
            if let StorageWrite::DocumentChange { value, .. } = write
                && let Some(slots) = value.get("nestedTools")
            {
                observed.lock().unwrap().push(slots.clone());
            }
        }
    });
    let id = world.submit(&engine, "go").await;
    let child = nested_with_pid(&world).await;
    let live = world.live().await;
    let slot = live.slot(child.id).unwrap();
    assert_eq!(slot.status, SlotStatus::Running);
    assert_eq!(
        (slot.pid, slot.pgid, slot.started_at),
        (Some(4242), Some(4242), Some(1761206400000))
    );
    assert_eq!(slot.output.as_deref(), Some("stream tail"));
    assert_eq!(slot.attempt, Some(1));
    assert_eq!(slot.replay, Some(komo_kernel::types::plan::Replay::Unsafe));
    assert!(!world.storage.progress_commits().is_empty());
    bash_gate.notify_one();
    world.until_log("start read #1").await;
    let live = world.live().await;
    let slot = live.slot(child.id).unwrap();
    assert_eq!(slot.status, SlotStatus::Done);
    assert!(slot.pid.is_none() && slot.output.is_none() && slot.entry.is_none());
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|slots| slots[0]["status"] == "pending"));
    assert!(seen.iter().any(|slots| slots[0]["status"] == "running"));
    assert!(seen.iter().any(|slots| slots[0]["status"] == "done"));
    drop(seen);
    after_gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

#[tokio::test]
async fn a_bash_view_is_bounded_in_the_nested_receipt_while_the_complete_stdout_stays_in_a_blob() {
    use super::super::nested::{NestedDoc, nested_address};
    let dir = tempfile::tempdir().unwrap();
    let world = World::turso(dir.path());
    let full = format!(
        "FIRST_OUT\n{}LAST_OUT\n",
        "line: content for the full blob\n".repeat(10_000)
    );
    let gate = Arc::new(Notify::new());
    let bash = Arc::new(
        TestTool::writer("bash", &world.log)
            .with_stdout(&full)
            .with_text(&full),
    );
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&gate));
    setup(&world, vec![bash, read]);
    script_round(
        &world,
        "const r = await tools.bash({ command: 'test' });\nawait tools.read({ path: 'hold' });\ntext('last: ' + String(r.text.includes('LAST_OUT')));",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.until_log("start read #1").await;
    let tasks = world.tasks("komo.tool").await;
    let parent = outer(&tasks).id;
    let child = nested(&tasks)[0];
    let doc = world
        .storage_handle()
        .find_document(&nested_address(parent, "c1"))
        .await
        .unwrap()
        .unwrap();
    let encoded = serde_json::to_string(&doc.value).unwrap();
    let doc: NestedDoc = serde_json::from_value(doc.value).unwrap();
    let receipt = doc.result.unwrap().script_result().unwrap();
    let text = receipt["text"].as_str().unwrap();
    assert!(
        text.contains("FIRST_OUT")
            && text.contains("LAST_OUT")
            && text.contains("超过单条结果上限"),
        "{text}"
    );
    assert!(text.contains(&format!("artifact://1/{}/1/result", child.id)));
    assert!(text.len() < 30 * 1024, "放不下只给头尾各一段");
    assert!(
        encoded.len() < 60 * 1024,
        "the full stdout is not in komo.nested"
    );
    let stored = tokio::fs::read_to_string(
        dir.path()
            .join(format!("tool-output/1/{}/1/stdout.txt", child.id)),
    )
    .await
    .unwrap();
    assert_eq!(stored, full);
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

#[tokio::test]
async fn an_unsafe_nested_bash_probes_a_surviving_child_before_becoming_uncertain() {
    use komo_tools::recovery::Liveness;
    let world = World::new();
    let bash = Arc::new(
        TestTool::writer("bash", &world.log)
            .with_child(fake_child())
            .hanging_first(1),
    );
    let after = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![bash.clone(), after.clone()]);
    quick_probe(&world);
    script_round(
        &world,
        "await tools.bash({ command: 'test' });\nawait tools.grep({ pattern: 'never' });",
    );
    world.probe.set(Liveness::Alive);
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    let child = nested_with_pid(&world).await;
    let engine = world.restart(engine).await;
    world
        .until(|| async { world.probe.asked().len() >= 2 })
        .await;
    assert_eq!(child_phase(&world, child.id).await["phase"], "probe");
    assert!(world.probe.asked().iter().all(|child| child.pid == 4242));
    assert_eq!((bash.runs(), after.runs()), (1, 0));
    world.probe.set(Liveness::Unknown);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(child_phase(&world, child.id).await["phase"], "probe");
    world.probe.set(Liveness::Gone);
    world.harness.wait(&engine, id).await.unwrap();
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain", "{view}");
    // 外层等到子进程结束才报：清单里是那条命令，结果不明；后面的调用没有执行。
    assert!(view.contains("脚本已中断"), "{view}");
    assert!(view.contains("- c1 bash(test) → 结果不明"), "{view}");
    assert_eq!((bash.runs(), after.runs()), (1, 0));
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_a_nested_bash_in_probe_records_its_surviving_pid_and_clears_slots() {
    use komo_kernel::traits::ToolOutputStore;
    use komo_tools::recovery::Liveness;
    let world = World::new();
    let bash = Arc::new(
        TestTool::writer("bash", &world.log)
            .with_child(fake_child())
            .hanging_first(1),
    );
    setup(&world, vec![bash.clone()]);
    quick_probe(&world);
    script_round(&world, "await tools.bash({ command: 'test' });");
    world.probe.set(Liveness::Alive);
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    let child = nested_with_pid(&world).await;
    let engine = world.restart(engine).await;
    world
        .until(|| async { child_phase(&world, child.id).await["phase"] == "probe" })
        .await;
    let parent = outer(&world.tasks("komo.tool").await).id;
    engine.abort_task(parent).await.unwrap();
    world.harness.wait(&engine, id).await.unwrap();
    let set = world.hooks.tools(CONV).await.unwrap();
    let attempt = super::super::tool::attempt_ref(&set.env, CONV, child.id, 1);
    let published = world.mem.find_published(&attempt).await.unwrap().unwrap();
    assert!(published.body.unwrap().preview.unwrap().contains("4242"));
    let tasks = world.tasks("komo.tool").await;
    assert!(matches!(
        outcome_of(nested(&tasks)[0]),
        TaskOutcome::Aborted { .. }
    ));
    assert_eq!(bash.runs(), 1);
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

#[tokio::test]
async fn a_complete_truncated_bash_output_is_reused_from_disk_before_probing_the_child() {
    use komo_kernel::types::refs::{ToolResultBody, ToolResultStatus};
    use komo_tools::recovery::Liveness;
    let dir = tempfile::tempdir().unwrap();
    let world = World::turso(dir.path());
    let stdout = "a full stdout line\n".repeat(10_000);
    let bash = Arc::new(
        TestTool::writer("bash", &world.log)
            .with_child(fake_child())
            .with_stdout(&stdout)
            .hanging_first(1),
    );
    let after = Arc::new(TestTool::reader("read", &world.log));
    setup(&world, vec![bash.clone(), after.clone()]);
    quick_probe(&world);
    script_round(
        &world,
        "const r = await tools.bash({ command: 'test' });\nawait tools.read({ path: 'hold' });\ntext('done');",
    );
    world.probe.set(Liveness::Alive);
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    let child = nested_with_pid(&world).await;
    let set = world.hooks.tools(CONV).await.unwrap();
    let attempt = super::super::tool::attempt_ref(&set.env, CONV, child.id, 1);
    engine.close().await.unwrap();
    // 结果已经发布、交付还没提交时崩溃：完整输出在盘上，重启后直接收下，不先探子进程。
    let writer = set.env.outputs.begin(&attempt).await.unwrap();
    let published = set
        .env
        .outputs
        .publish(
            writer,
            ToolResultBody {
                status: ToolResultStatus::Completed,
                result: json!({"exit_code": 0}),
                error: None,
                exit_code: Some(0),
                artifacts: vec![],
                images: vec![],
                preview: Some("LAST_OUT\n".into()),
            },
        )
        .await
        .unwrap();
    assert!(!super::super::nested::reusable(&published, "grep"));
    let engine = world.open().await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain", "{view}");
    assert!(
        view.contains("- c1 bash(test) → 完成"),
        "已发布的完整输出照收：{view}"
    );
    assert!(
        world.probe.asked().is_empty(),
        "complete output wins before probe"
    );
    assert_eq!(bash.runs(), 1, "unsafe bash is never executed again");
    assert_eq!(after.runs(), 0, "the script is not replayed");
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

#[tokio::test]
async fn a_nested_host_timeout_stays_uncertain_on_disk_and_stops_following_calls() {
    use komo_kernel::traits::ToolOutputStore;
    use komo_kernel::types::refs::ToolResultStatus;
    use komo_kernel::types::tool::ToolError;
    let world = World::new();
    let bash = Arc::new(TestTool {
        execute_error: Some(ToolError::Timeout { after_secs: 1 }),
        ..TestTool::writer("bash", &world.log)
    });
    let after = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![bash, after.clone()]);
    script_round(
        &world,
        "try {\n  await tools.bash({ command: 'test' });\n} catch {}\nawait tools.grep({ pattern: 'never' });",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain", "{view}");
    assert_eq!(after.runs(), 0);
    let tasks = world.tasks("komo.tool").await;
    let child = nested(&tasks)[0];
    let set = world.hooks.tools(CONV).await.unwrap();
    let attempt = super::super::tool::attempt_ref(&set.env, CONV, child.id, 1);
    let published = world.mem.find_published(&attempt).await.unwrap().unwrap();
    assert_eq!(published.status, ToolResultStatus::Uncertain);
    assert!(
        super::super::nested::NestedResult::from_bash(
            &published,
            &attempt,
            &set.env.projection,
            None,
            false
        )
        .unwrap()
        .uncertain
    );
    engine.close().await.unwrap();
}

/// 子进程结束之后，Safe 的嵌套调用自己重跑完（新一次尝试，旧尝试的进度清掉）；脚本不重放，
/// 后面的调用不会执行，外层把清单交给模型。
#[tokio::test]
async fn a_safe_nested_call_reruns_after_probe_but_the_script_is_not_replayed() {
    use komo_tools::recovery::Liveness;
    let world = World::new();
    let read = Arc::new(
        TestTool::reader("read", &world.log)
            .with_child(fake_child())
            .hanging_first(1),
    );
    let after = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read.clone(), after.clone()]);
    quick_probe(&world);
    script_round(
        &world,
        "await tools.read({ path: 'test' });\nawait tools.grep({ pattern: 'hold' });",
    );
    world.probe.set(Liveness::Alive);
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    let child = nested_with_pid(&world).await;
    let engine = world.restart(engine).await;
    world
        .until(|| async { child_phase(&world, child.id).await["phase"] == "probe" })
        .await;
    world.probe.set(Liveness::Gone);
    world.harness.wait(&engine, id).await.unwrap();

    assert_eq!(read.runs(), 2, "the safe call reran by itself");
    assert_eq!(
        after.runs(),
        0,
        "the script is not replayed past the interruption"
    );
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "uncertain", "{view}");
    assert!(
        view.contains(r#"- c1 read({"path":"test"}) → 完成"#),
        "{view}"
    );
    assert!(!view.contains("grep"), "{view}");
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

/// `docs/lean.md` 第二次修订 §2：无人值守的 Run 里，被点名的对外工具不执行，报错让模型先问用户；
/// 工具一次也没执行。（顶层与脚本里一样，见 `tests/confirm.rs`。）
#[tokio::test]
async fn an_outward_sub_call_in_an_unattended_run_is_refused_without_running() {
    let world = World::new();
    let send = Arc::new(TestTool {
        outward: true,
        ..mcp_writer("send", &world.log)
    });
    setup(&world, vec![send.clone()]);
    script_round(
        &world,
        "try {\n  await tools.send({ to: 'x' });\n} catch (e) {\n  if (e instanceof ToolError) text('refused: ' + e.message);\n}",
    );
    let engine = world.open().await;
    let id = world
        .harness
        .submit(
            &engine,
            CONV,
            SubmissionDraft::input("tick")
                .with_entry(super::super::InputEntry::new("cron.input", None)),
        )
        .await
        .unwrap();
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed");
    assert!(view.contains("send 需要用户同意"), "{view}");
    assert!(view.contains(r#"tools.item({ action: "ask""#), "{view}");
    assert_eq!(send.runs(), 0);
    engine.close().await.unwrap();
}

#[tokio::test]
async fn repeated_script_errors_warn_once_even_when_code_changes() {
    let world = World::new();
    setup(&world, vec![]);
    for i in 0..7 {
        world.script.calls(&[(&format!("c{i}"),"codemode",json!({"description":format!("try {i}"),"code":format!("throw new Error('same'); // {i}")}))]);
    }
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(world.script.request_count(), 8);
    assert_eq!(
        world
            .entries_of("komo.note")
            .await
            .iter()
            .filter(|e| e.data.as_ref().is_some_and(|d| d["count"] == 6))
            .count(),
        1
    );
    engine.close().await.unwrap();
}

#[tokio::test]
async fn a_changed_nested_result_breaks_the_streak_even_if_script_prints_nothing() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    setup(&world, vec![read.clone()]);
    let gate = Arc::new(Notify::new());
    for i in 0..6 {
        let call = Step::Reply(call_reply(&[(
            &format!("c{i}"),
            "codemode",
            json!({"description":"check","code":"await read('a')"}),
        )]));
        world.script.push(if i == 5 {
            Step::Gate(gate.clone(), Box::new(call))
        } else {
            call
        });
    }
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world
        .until(|| async { world.script.request_count() == 6 })
        .await;
    assert_eq!(read.runs(), 5);
    let changed = Arc::new(TestTool::reader("read", &world.log).with_text("new"));
    setup(&world, vec![changed.clone()]);
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(changed.runs(), 1);
    assert!(
        !world
            .entries_of("komo.note")
            .await
            .iter()
            .any(|e| e.data.as_ref().is_some_and(|d| d.get("count").is_some()))
    );
    engine.close().await.unwrap();
}

/// \`docs/codemode.md\` §5：bash 正常退出、退出码非零（grep 没匹配）是个值，不算失败——脚本拿到
/// 干净的 \`r.text\`（\`exit=1\` 一行加输出），外层不写「失败」，末尾摘要单独计「bash 非零退出」。
#[tokio::test]
async fn a_bash_nonzero_exit_is_a_value_counted_apart_from_failures() {
    use komo_kernel::types::refs::ToolResultStatus;
    use komo_kernel::types::tool::ToolOutput;
    let world = World::new();
    let bash = Arc::new(TestTool {
        output: Some(ToolOutput {
            status: ToolResultStatus::Failed,
            result: json!({"exit_code": 1, "stdout_excerpt": "", "stderr_excerpt": "", "timed_out": false}),
            exit_code: Some(1),
            artifacts: vec![],
            images: vec![],
            preview: Some("exit=1 stdout=0B stderr=0B\n".into()),
        }),
        ..TestTool::writer("bash", &world.log)
    });
    setup(&world, vec![bash]);
    script_round(
        &world,
        "const r = await tools.bash({ command: 'grep x f' });\ntext(r.status + ' ' + r.result.exit_code + ' ' + JSON.stringify(r.text));",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed", "{view}");
    assert!(view.contains(r#"failed 1 "exit=1\n""#), "{view}");
    assert!(view.contains("bash 非零退出 1 次（exit 1×1）"), "{view}");
    assert!(!view.contains("失败"), "{view}");
    engine.close().await.unwrap();
}

/// \`docs/codemode.md\` §5：read 找不到文件不抛，返回 \`{status: "failed", text, result: null}\`，
/// 脚本接着往下走；别的失败（参数错等）照旧抛 ToolError。
#[tokio::test]
async fn a_missing_file_read_is_a_failed_value_not_a_throw() {
    use komo_kernel::types::tool::ToolError;
    let world = World::new();
    let read = Arc::new(TestTool {
        execute_error: Some(ToolError::Failed {
            message: "/nope.txt 不存在".into(),
        }),
        ..TestTool::reader("read", &world.log)
    });
    let after = Arc::new(TestTool::reader("grep", &world.log));
    setup(&world, vec![read, after.clone()]);
    script_round(
        &world,
        "const r = await tools.read({ path: '/nope.txt' });\nconst g = await tools.grep({ pattern: 'x' });\ntext([r.status, r.text, String(r.result), g.text].join(' | '));",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (_status, view) = only_result(&world).await;
    assert!(
        view.contains("failed | /nope.txt 不存在 | null | grep output"),
        "{view}"
    );
    assert!(!view.contains("<traceback>"), "{view}");
    assert_eq!(after.runs(), 1, "脚本没被打断");
    engine.close().await.unwrap();
}

/// 调用多于 5 次的顺利脚本末尾仍附调用摘要（模型未必记得调了什么）。
#[tokio::test]
async fn a_busy_script_still_ends_with_the_call_summary() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    setup(&world, vec![read]);
    script_round(
        &world,
        "for (let i = 0; i < 6; i++) await tools.read({ path: 'a' + i });\ntext('done');",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (_status, view) = only_result(&world).await;
    assert!(view.contains("调用了 6 次工具：read×6"), "{view}");
    engine.close().await.unwrap();
}

fn detached_bash(world: &World) -> TestTool {
    use komo_kernel::types::refs::ToolResultStatus;
    use komo_kernel::types::tool::ToolOutput;
    TestTool {
        output: Some(ToolOutput {
            status: ToolResultStatus::Completed,
            result: json!({"detached": "mon-1", "detached_short": "abc", "stdout_excerpt": "partial\n",
                "stderr_excerpt": "", "timed_out": false, "stdout_bytes": 8, "stderr_bytes": 0}),
            exit_code: None,
            artifacts: vec![],
            images: vec![],
            preview: Some("已转后台 #abc\npartial\n".into()),
        }),
        ..TestTool::writer("bash", &world.log)
    }
}

/// `docs/codemode.md` §5（REPORT 第 11 条方案 2）：嵌套 bash 带着「脚本到点前」的转后台时刻；
/// 转了后台的命令在脚本里是「已转后台 #短号」加已有输出，外层结果写明它在后台、跑完会唤醒。
#[tokio::test]
async fn a_nested_bash_still_running_at_the_deadline_is_handed_to_the_background() {
    let world = World::new();
    let bash = Arc::new(detached_bash(&world));
    setup(&world, vec![bash.clone()]);
    script_round(
        &world,
        "const r = await tools.bash({ command: 'sleep 999' });\ntext(r.text);",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed", "{view}");
    assert!(view.contains("已转后台 #abc"), "{view}");
    assert!(view.contains("partial"), "{view}");
    // 脚本自己打出了「已转后台 #abc」，外层不再重复列一遍。
    assert_eq!(view.matches("已转后台 #abc").count(), 1, "{view}");
    let after = bash.detach_afters.lock().unwrap()[0].expect("嵌套 bash 带转后台时刻");
    // 没有接手方（测试替身）时照旧：home 会话默认 45 秒，留 2 秒余量给转后台。
    assert!(
        after <= Duration::from_secs(43) && after > Duration::from_secs(30),
        "{after:?}"
    );
    engine.close().await.unwrap();
}

/// 时限短到留不出转后台的余量（timeout_s=1）：不带转后台时刻，到点照旧杀。
#[tokio::test]
async fn a_deadline_too_short_to_detach_gives_no_detach_time() {
    let world = World::new();
    let bash = Arc::new(TestTool::writer("bash", &world.log));
    setup(&world, vec![bash.clone()]);
    script_round_with(
        &world,
        "await tools.bash({ command: 'true' });\ntext('ok');",
        1,
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(*bash.detach_afters.lock().unwrap(), vec![None]);
    engine.close().await.unwrap();
}

/// 脚本没把转后台的结果打出来：外层结果补一行「c1 bash 已转后台 #短号」和那时的输出。
#[tokio::test]
async fn a_detached_bash_the_script_did_not_print_is_listed_in_the_result() {
    let world = World::new();
    let bash = Arc::new(detached_bash(&world));
    setup(&world, vec![bash.clone()]);
    script_round(
        &world,
        "await tools.bash({ command: 'sleep 999' });\ntext('started');",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();
    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed", "{view}");
    assert!(view.contains("started"), "{view}");
    assert!(view.contains("c1 bash 已转后台 #abc"), "{view}");
    assert!(view.contains("partial"), "{view}");
    engine.close().await.unwrap();
}

/// 并发 `Promise.all` 的多个子调用在 `biased; select!` + `AdmitBatcher` 下合并为单次结构性
/// commit 批量准入，且 `c1..c8` 严格连续、结果全部正确。
#[tokio::test]
async fn concurrent_promise_all_calls_are_admitted_in_one_batch_commit() {
    use super::super::nested::{NESTED_DOC, nested_address, nested_key};
    use komo_kernel::durable::StorageWrite;

    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log).with_text("ok"));
    setup(&world, vec![read.clone()]);
    script_round(
        &world,
        "const paths = Array.from({ length: 8 }, (_, i) => 'f' + (i + 1) + '.txt');\n\
         const results = await Promise.all(paths.map((path) => tools.read({ path })));\n\
         text(results.length + ':' + results.map((r) => r.text).join(','));",
    );
    let engine = world.open().await;
    let admit_batches = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
    let observed = admit_batches.clone();
    engine.line().subscribe_commits(move |publication| {
        let count = publication
            .writes
            .iter()
            .filter(|write| {
                matches!(
                    write,
                    StorageWrite::DocumentCreate(doc) if doc.address.kind == NESTED_DOC
                )
            })
            .count();
        if count > 0 {
            observed.lock().unwrap().push(count);
        }
    });

    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed", "{view}");
    assert!(view.contains("8:ok,ok,ok,ok,ok,ok,ok,ok"), "{view}");
    assert_eq!(read.runs(), 8);

    let batches = admit_batches.lock().unwrap().clone();
    assert_eq!(
        batches,
        vec![8],
        "expected all 8 concurrent calls to be admitted in one batch commit, got {batches:?}"
    );
    assert!(
        world
            .storage
            .commit_log()
            .iter()
            .all(|commit| !commit.writes.is_empty()),
        "load_docs/read_doc must not produce empty commits"
    );

    let tasks = world.tasks("komo.tool").await;
    let owner = outer(&tasks).id;
    let children = nested(&tasks);
    assert_eq!(children.len(), 8);
    for (idx, child) in children.iter().enumerate() {
        let key = nested_key(idx + 1);
        assert_eq!(child.input["key"], key);
        assert_eq!(
            child.input["arguments"]["path"],
            format!("f{}.txt", idx + 1)
        );
        assert!(completed(child), "{:?}", child.state);
        let address = nested_address(owner, &key);
        assert!(
            world
                .storage
                .find_document(&address)
                .await
                .unwrap()
                .is_none(),
            "nested doc {key} should be retired after completion"
        );
    }
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

/// `load_docs` 与 `read_doc` 走线外 `find_document`，整个执行与正常收尾（`abort_and_load_docs`）
/// 期间不会产生任何空 commit。
#[tokio::test]
async fn load_docs_and_read_doc_do_not_issue_commits() {
    use super::super::nested::{nested_address, nested_key};

    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log).with_text("item"));
    setup(&world, vec![read.clone()]);
    script_round(
        &world,
        "const out = [];\n\
         for (let i = 1; i <= 4; i++) {\n\
           out.push((await tools.read({ path: 's' + i + '.txt' })).text);\n\
         }\n\
         text(out.join('-'));",
    );
    let engine = world.open().await;
    let id = world.submit(&engine, "go").await;
    world.harness.wait(&engine, id).await.unwrap();

    let (status, view) = only_result(&world).await;
    assert_eq!(status, "completed", "{view}");
    assert!(view.contains("item-item-item-item"), "{view}");
    assert_eq!(read.runs(), 4);

    let log = world.storage.commit_log();
    assert!(
        log.iter().all(|commit| !commit.writes.is_empty()),
        "read-only load_docs/read_doc must not issue empty commits: {log:?}"
    );

    let tasks = world.tasks("komo.tool").await;
    let owner = outer(&tasks).id;
    let children = nested(&tasks);
    assert_eq!(children.len(), 4);
    for (idx, child) in children.iter().enumerate() {
        let key = nested_key(idx + 1);
        assert_eq!(child.input["key"], key);
        assert!(completed(child), "{:?}", child.state);
        assert!(
            world
                .storage
                .find_document(&nested_address(owner, &key))
                .await
                .unwrap()
                .is_none(),
            "nested doc {key} should be retired"
        );
    }
    assert!(world.live().await.nested_tools.is_none());
    engine.close().await.unwrap();
}

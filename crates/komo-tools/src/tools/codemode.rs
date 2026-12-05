//! `codemode`：一段在 djs（JavaScript / TypeScript 沙箱）里跑的脚本（`docs/codemode.md`）。
//!
//! 与 [`super::task`] 同一个模式：这里只有定义与 `prepare`（含字面编排调用拒绝与编译检查），
//! 执行在 harness（`Operation::Codemode` 分流到 `durable::harness::codemode`）——脚本里的
//! 工具调用要回到宿主判定并建嵌套任务，工具自己够不到它。

use async_trait::async_trait;
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::ids::OperationId;
use komo_kernel::types::plan::{
    DEFAULT_SCRIPT_TIMEOUT_SECS, ExecutionPlan, Operation, PlanVersions, RecoveryMode,
};
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::{Deserialize, Serialize};

use super::{normalized, parse_args, plan_time};

pub const CODEMODE_TOOL: &str = "codemode";

/// 脚本里调不了的：编排操作（派 worker、挂监听只走 shell 里的 `komo worker` / `komo monitor`）、脚本自己，
/// 以及不挂进脚本的 `rg` / `write`（搜索用 `$`rg …``，
/// 写文件用 `edit` 或 shell；`docs/lean.md` §2.1）。
///
/// 执行器用它把这些名字挡在 `TOOLS` 与子调用之外；`prepare` 在脚本跑起来之前拒绝
/// 字面调用，避免执行到一半才发现不支持、前面的副作用却已经发生。
pub const NOT_IN_SCRIPTS: &[&str] = &["codemode", "task", "monitor", "monitor_stop", "rg", "write"];

/// `tool://codemode/doc` 的长说明：不进工具定义（`ToolDefinition::doc`）。
const CODEMODE_DOC: &str = "\
- 入口：`$`命令``（shell，即 tools.bash，含 komo …）、read(path)（能看图）、edit({ path, edits })，\
以及 tools.<服务>.*（已接入的外部服务）。rg 与 write 不在脚本里：搜索用 $`rg …`，新建或整体覆盖文件用 shell。\n\
- 工具发现：ALL_TOOLS（数组，[{name, description}]）、\
searchTools(query, limit=8, namespace=null)、describeTool(name)（说明与参数 schema）、\
describeNamespace(name)（一台 MCP 服务器的说明、instructions 与工具名）；也兼容 snake_case 别名 \
search_tools / describe_tool / describe_namespace。\n\
- 所有 tools.<name>(args) 与 $、read、edit 均为 async 函数（返回 Promise），顶层可直接 await。\n\
- 并发：用原生 Promise.all([...]) 或 Promise.allSettled([...]) 并发调用彼此独立的工具；\
支持多跳链式并发（先完成的链立刻继续下一跳，不被慢调用阻塞）。不要并发改同一个文件：后一个会得到版本冲突。\n\
- 同一文件改多处用一次 edit({ path, edits: [{ match_text, replace_text }] })。\n\
- 每个子调用独立提交，已完成的修改不会因后续失败回滚；需要继续处理其他项时用 Promise.allSettled 或 \
try { ... } catch (e) { if (e instanceof ToolError) ... }。\n\
- 脚本是短命的：不转后台、不挂起，也不会在 Gateway 重启后重放。被重启打断时结果写「已中断」，\
附已执行的子调用清单（对外的标 ← 对外）；是否重做由你核对后决定。\n\
- 到点（timeout_s，默认 120 秒，上限 home 会话 600 秒、worker 会话 7200 秒）先对在跑的命令发 SIGTERM，\
5 秒后 SIGKILL 整个进程组，返回已有输出与 [killed after Ns]。要跑更久：komo monitor start --on-exit，或交给 worker。\n\
- $ 的非零退出正常返回 status='failed' 与 result.exit_code；输出放不下时给头尾并写明完整输出的绝对路径，需要就用 sed / rg 去读。\n\
- 一段脚本最多调 256 次工具；完整输出会落盘，给模型的视图统一受结果预算限制。";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeArgs {
    /// 一句人话：这段脚本要做什么。界面用它当步骤标题。
    pub description: String,
    pub code: String,
    /// 墙钟上限（秒），省略 = [`DEFAULT_SCRIPT_TIMEOUT_SECS`]；上限按会话类型，由 harness 核对。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u64>,
}

#[derive(Debug, Default)]
pub struct CodemodeTool;

impl CodemodeTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for CodemodeTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: CODEMODE_TOOL.into(),
            description: "你唯一的工具：写一段 TypeScript / JavaScript 脚本（async 函数体，顶层可直接 await 与 return），\
                          shell、读写文件、已接入的外部服务都在脚本里调用，只有脚本的输出回到你这里。\
                          description 用一句人话说明这段脚本要做什么。\n\
                          例子（并发读两个文件，再跑一条命令）：\n\
                          const [a, b] = await Promise.all([read(\"src/a.rs\"), read(\"src/b.rs\")]);\n\
                          const r = await $`wc -l ${\"src/a.rs\"} ${\"src/b.rs\"}`;\n\
                          text(r.text);\n\
                          脚本跑在纯内存 djs（现代严格模式 JS + TypeScript 类型擦除）沙箱里：引擎内没有文件、网络、\
                          子进程或环境变量，这些都经下面的入口。\n\
                          - $`命令`：跑 shell（bash），含 komo …；`${}` 插进去的值自动按 shell 单词转义。返回 \
                          { status, text, result }，非零退出正常返回 status='failed' 与 result.exit_code，不抛错。\n\
                          - read(path)：读文件，能看图；edit({ path, edits: [{ match_text, replace_text }] })：改文件。\
                          没有 rg 与 write：搜索用 $`rg …`，新建文件用 shell。\n\
                          - tools.<服务>.*：已接入的外部服务；先 searchTools(query) 找，再 describeTool(name) 看参数。\
                          参数传单个对象，返回 { status, text, result }；先检查 status。\
                          MCP 的 result 是原生 CallToolResult，业务数据可能在 structuredContent，\
                          或需 JSON.parse(content 中的 text)；不要猜外层有 data。\
                          工具名里的 - 写成 _；写错名字立即抛带候选提示的 ToolError。\n\
                          - 并发：直接用 Promise.all / Promise.allSettled。\n\
                          - text(value)：加一段输出（非字符串自动 JSON 缩进 2 格）；也可直接顶层 return 值。\
                          console.log(...) 附在输出末尾。\n\
                          - ToolError：工具调用失败或被拒时抛出的 Error 子类。\n\
                          - timeout_s：默认 120 秒，上限 home 会话 600 秒、worker 会话 7200 秒。到点杀掉在跑的命令并返回已有输出，\
                          不会自动转后台；要跑更久用 komo monitor start --on-exit 或交给 worker。\n\
                          脚本不会在 Gateway 重启后重放：被打断时只告诉你已执行了哪些子调用。\n\
                          工具发现与更多细节见 tool://codemode/doc。"
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "一句人话：这段脚本要做什么（界面用它当步骤标题）"
                    },
                    "code": {
                        "type": "string",
                        "description": "TypeScript 或 JavaScript 源码（async 函数体，顶层可用 await / return；非 Python）"
                    },
                    "timeout_s": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "墙钟上限，秒；省略 = 120，上限按会话类型（home 600、worker 7200）。到点杀进程组并返回已有输出"
                    }
                },
                "required": ["description", "code"],
                "additionalProperties": false
            }),
            doc: Some(CODEMODE_DOC.into()),
        }
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let args: CodemodeArgs = parse_args(args, CODEMODE_TOOL)?;
        if args.description.trim().is_empty() {
            return Err(ToolError::InvalidArguments {
                message: "description 不能是空的：用一句人话写这段脚本要做什么".into(),
            });
        }
        if args.code.trim().is_empty() {
            return Err(ToolError::InvalidArguments {
                message: "code 不能是空的".into(),
            });
        }
        if args.timeout_s == Some(0) {
            return Err(ToolError::InvalidArguments {
                message: "timeout_s 至少是 1 秒；省略 = 120".into(),
            });
        }
        let refused = refused_calls(&args.code);
        if !refused.is_empty() {
            return Err(ToolError::InvalidArguments {
                message: format!(
                    "脚本里调不了 {}：脚本没有运行。脚本里能调 $`…`（shell）、read、edit 与 MCP 工具；\
                     搜索用 $`rg …`，写文件用 edit 或 shell；编排操作请用 komo 命令",
                    refused.join("、")
                ),
            });
        }
        if let Err(syntax) = crate::codemode::worker::compile_check(&args.code) {
            return Err(ToolError::InvalidArguments {
                message: format!("脚本编译失败，没有运行：{syntax}"),
            });
        }
        Ok(ExecutionPlan {
            operation_id: OperationId::new_at(plan_time()),
            source: ctx.source.clone(),
            tool: CODEMODE_TOOL.into(),
            operation: Operation::Codemode {
                code: args.code.clone(),
                timeout_secs: args.timeout_s.unwrap_or(DEFAULT_SCRIPT_TIMEOUT_SECS),
            },
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            args: normalized(&args)?,
            cwd: Some(ctx.cwd.clone()),
            targets: vec![],
            versions: PlanVersions::default(),
            // 脚本不重放：被打断就报已执行的子调用，由模型核对（`docs/lean.md` §2.1）。
            recovery: RecoveryMode::NoSafeRecovery,
            then_run: None,
        })
    }

    async fn execute(
        &self,
        _plan: komo_kernel::types::plan::ExecutionPlan,
        _ctx: &ToolContext,
        _sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::Failed {
            message: "codemode 由 executor 执行：这台 Gateway 没有接上 worker".into(),
        })
    }
}

/// 脚本正文里出现的 `tools.<名字>(`，名字在 [`NOT_IN_SCRIPTS`] 里的那些（去重、按出现顺序）。
///
/// 只认字面点访问，不解析 JS：`tools["task"]` 这种绕法认不出，执行器照样会在那一次子调用上拒
/// （同时 `tools` Proxy 里本来也没有这个键）。前面紧挨着标识符字符的不算（`mytools.task(` 不是我们的 `tools`）。
fn refused_calls(code: &str) -> Vec<&'static str> {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out: Vec<&'static str> = Vec::new();
    for (at, _) in code.match_indices("tools.") {
        if code[..at].chars().next_back().is_some_and(is_ident) {
            continue;
        }
        let rest = &code[at + "tools.".len()..];
        let name_len = rest.find(|c: char| !is_ident(c)).unwrap_or(rest.len());
        let (name, after) = rest.split_at(name_len);
        if !after.trim_start().starts_with('(') {
            continue;
        }
        if let Some(hit) = NOT_IN_SCRIPTS.iter().find(|n| **n == name)
            && !out.contains(hit)
        {
            out.push(hit);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orchestration_and_recursive_scripts_are_found_before_the_script_runs() {
        let code = "await tools.edit({ path: 'a', edits: [] });\n\
                    await tools.write({ path: 'b', content: 'x' });\n\
                    await tools.task({ prompt: 'x' });\n\
                    await tools.rg({ pattern: 'x' });\n\
                    await tools.codemode({ code: 'x' });\n\
                    await tools.monitor({ command: 'x', title: 't' });\n\
                    await tools.monitor_stop({ monitor_id: '1' });\n\
                    await tools.task({ prompt: 'y' });";
        assert_eq!(
            refused_calls(code),
            vec!["write", "task", "rg", "codemode", "monitor", "monitor_stop"]
        );
    }

    #[test]
    fn file_tools_bash_mcp_and_lookalikes_are_not_refused() {
        let code = "await tools.edit({ path: 'a', edits: [] });\n\
                    await tools.bash({ command: 'echo hi' });\n\
                    await tools.read({ path: 'a' });\n\
                    await tools.mcp__devops_mcp_prod__issue_get_info({ key: 'GD-1' });\n\
                    mytools.task({ prompt: 'x' });\n\
                    console.log(tools.task_history);";
        assert!(refused_calls(code).is_empty());
    }
}

#[cfg(test)]
mod prepare_tests {
    use komo_kernel::types::plan::Operation;

    use super::*;
    use crate::tools::test_support::context;

    async fn prepare(args: serde_json::Value) -> Result<ExecutionPlan, ToolError> {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        CodemodeTool::new().prepare(args, &ctx).await
    }

    #[tokio::test]
    async fn description_is_required_and_a_blank_one_is_refused() {
        for args in [
            serde_json::json!({ "code": "text('x')" }),
            serde_json::json!({ "description": "  ", "code": "text('x')" }),
        ] {
            let error = prepare(args).await.unwrap_err();
            assert!(
                matches!(&error, ToolError::InvalidArguments { message } if message.contains("description")),
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn timeout_defaults_to_120_seconds_and_zero_is_refused() {
        let plan = prepare(serde_json::json!({ "description": "x", "code": "text('x')" }))
            .await
            .unwrap();
        assert!(matches!(
            plan.operation,
            Operation::Codemode {
                timeout_secs: 120,
                ..
            }
        ));
        let plan = prepare(
            serde_json::json!({ "description": "x", "code": "text('x')", "timeout_s": 900 }),
        )
        .await
        .unwrap();
        assert!(matches!(
            plan.operation,
            Operation::Codemode {
                timeout_secs: 900,
                ..
            }
        ));
        let error =
            prepare(serde_json::json!({ "description": "x", "code": "text('x')", "timeout_s": 0 }))
                .await
                .unwrap_err();
        assert!(error.to_string().contains("timeout_s"), "{error}");
    }

    #[tokio::test]
    async fn rg_and_write_are_refused_before_the_script_runs_with_the_replacement() {
        let error = prepare(serde_json::json!({
            "description": "x",
            "code": "await tools.write({ path: 'a', content: 'b' });",
        }))
        .await
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("write") && text.contains("$`rg"), "{text}");
    }

    #[test]
    fn the_declared_schema_requires_description_and_code_only() {
        let definition = CodemodeTool::new().definition();
        assert_eq!(
            definition.parameters["required"],
            serde_json::json!(["description", "code"])
        );
        assert!(definition.parameters["properties"]["timeout_s"].is_object());
    }

    #[test]
    fn a_codemode_call_is_never_replayed() {
        assert_eq!(
            CodemodeTool::new().replay(),
            komo_kernel::types::plan::Replay::Unsafe
        );
    }
}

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

/// 脚本里调不了的：脚本自己。派 worker、登记定时只走 shell 里的 `komo worker` / `komo automation`。
///
/// 执行器用它把这些名字挡在 `TOOLS` 与子调用之外；`prepare` 在脚本跑起来之前拒绝
/// 字面调用，避免执行到一半才发现不支持、前面的副作用却已经发生。
pub const NOT_IN_SCRIPTS: &[&str] = &["codemode"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeArgs {
    /// 一句人话：这段脚本要做什么。界面用它当步骤标题。
    pub description: String,
    pub code: String,
    /// 墙钟上限（秒），省略 = [`DEFAULT_SCRIPT_TIMEOUT_SECS`]（worker 会话由 harness 换成它的默认值）；上限按会话类型，由 harness 核对。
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
    /// `tool://codemode/doc`：完整参考（入口全表、api()、子调用返回、上限、被打断之后），description 里只留最常用的。
    fn doc(&self) -> Option<String> {
        Some(include_str!("../codemode/doc.md").to_string())
    }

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
                          脚本跑在纯内存 djs（严格模式 JS + TS 类型擦除）沙箱里，没有文件、网络、子进程、环境变量，都经下面的入口：\n\
                          - $`命令`：跑 bash（含 komo …），${} 插值自动按 shell 单词转义。返回 { status, text, result }；\
                          text 是 stdout（stderr 接在 [stderr] 后，非零退出时开头一行 exit=N）。非零退出不抛错、不算工具失败：\
                          status='failed'，退出码在 result.exit_code。\n\
                          - read(path) 读文件，能看图，也返回 { status, text, result }，文件不存在时 status='failed'、不抛错；edit({ path, edits: [{ match_text, replace_text }] }) 改文件，同一文件多处一次改完。\
                          搜索用 $`rg …`（没装 rg 的机器用 grep -rn），新建或整体覆盖文件用 shell。\n\
                          - tools.<名字>(args)：外部服务，先 await api(\"服务名或要找的功能\") 查签名。参数是单个对象，\
                          返回 { status, text, result }，先查 status；MCP 的 result 是原生 CallToolResult，数据在 structuredContent \
                          或 JSON.parse(content 里的 text)，外层没有 data。名字里的 - 写成 _，写错立即抛带候选的 ToolError。\n\
                          - 互不依赖的几步放进同一个脚本，并发用 Promise.all / allSettled。text(value) 加一段输出（非字符串转成缩进 JSON；子调用结果只打它的 text），也可顶层 return；\
                          console.log 附在末尾。ToolError 是工具调用失败或被拒时抛的 Error 子类。\n\
                          - timeout_s 是让出时间：省略时 home 会话 45 秒、worker 会话 600 秒，上限 home 600、worker 7200（以系统提示里的数为准）。\
                          到点脚本不被杀，整段转后台接着跑：这次带着已有输出返回「已转后台 #短号」，跑完唤醒你交回最终输出；\
                          同一轮要结果用 komo bg wait 短号（对话会话最多等 9 秒）。慢的就让它转后台，别 sleep 轮询；结果回来之前别改它正在写的文件。\n\
                          - store(key, value) / load(key)：同一会话跨调用存小状态（JSON；load 给副本，store(key, undefined) 删键），脚本成功结束才提交。\n\
                          脚本不会在 Gateway 重启后重放：被打断时只告诉你已执行了哪些子调用。\n\
                          完整参考：read(\"tool://codemode/doc\")。"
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
                        "description": "让出时间，秒；省略时 home 会话 45、worker 会话 600，上限按会话类型（home 600、worker 7200）。到点脚本整段转后台接着跑，跑完唤醒你交回最终输出"
                    }
                },
                "required": ["description", "code"],
                "additionalProperties": false
            }),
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
                message: "timeout_s 至少是 1 秒；省略就用这个会话类型的默认值".into(),
            });
        }
        let refused = refused_calls(&args.code);
        if !refused.is_empty() {
            return Err(ToolError::InvalidArguments {
                message: format!(
                    "脚本里调不了 {}：脚本没有运行。脚本里能调 $`…`（shell）、read、edit 与 MCP 工具；\
                     派 worker、挂监听等请在 shell 里用 komo 命令",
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
/// 只认字面点访问，不解析 JS：`tools["codemode"]` 这种绕法认不出，执行器照样会在那一次子调用上拒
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
    fn a_recursive_script_is_found_before_the_script_runs() {
        let code = "await tools.edit({ path: 'a', edits: [] });\n\
                    await tools.codemode({ code: 'x' });\n\
                    await tools.codemode({ code: 'y' });";
        assert_eq!(refused_calls(code), vec!["codemode"]);
    }

    #[test]
    fn file_tools_bash_mcp_and_lookalikes_are_not_refused() {
        let code = "await tools.edit({ path: 'a', edits: [] });\n\
                    await tools.bash({ command: 'echo hi' });\n\
                    await tools.read({ path: 'a' });\n\
                    await tools.mcp__devops_mcp_prod__issue_get_info({ key: 'GD-1' });\n\
                    mytools.codemode({ code: 'x' });\n\
                    console.log(tools.codemode_history);";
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
    async fn timeout_defaults_to_45_seconds_and_zero_is_refused() {
        let plan = prepare(serde_json::json!({ "description": "x", "code": "text('x')" }))
            .await
            .unwrap();
        assert!(matches!(
            plan.operation,
            Operation::Codemode {
                timeout_secs: 45,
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

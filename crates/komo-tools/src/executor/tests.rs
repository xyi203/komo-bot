//! 工具目录的验收：装、撤、按能力面渲染 schema。

use std::sync::Arc;

use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::plan::ExecutionPlan;
use komo_kernel::types::surface::AgentSurface;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolExposure, ToolOutput};
use serde_json::json;

use super::ToolExecutor;

/// 只有名字和曝光方式的工具：目录测试不执行它。
#[derive(Debug)]
struct Named {
    name: &'static str,
    exposure: ToolExposure,
}

fn direct(name: &'static str) -> Arc<dyn Tool> {
    Arc::new(Named {
        name,
        exposure: ToolExposure::Direct,
    })
}

#[async_trait::async_trait]
impl Tool for Named {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.into(),
            description: "测试用".into(),
            parameters: json!({ "type": "object" }),
            doc: None,
        }
    }

    async fn prepare(
        &self,
        _args: serde_json::Value,
        _ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        unreachable!("目录测试不调")
    }

    async fn execute(
        &self,
        _plan: ExecutionPlan,
        _ctx: &ToolContext,
        _sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        unreachable!("目录测试不调")
    }

    fn exposure(&self) -> ToolExposure {
        self.exposure
    }
}

fn names(definitions: Vec<ToolDefinition>) -> Vec<String> {
    definitions
        .into_iter()
        .map(|definition| definition.name)
        .collect()
}

/// 热重载撤掉的工具（照 pi 的 `hideTools`，`docs/mcp.md` §2.2）：目录里没了，新 Run 看不到；
/// 撤的原因留着给钩子放桩；同名的挂回来就又在了，原因随之清掉。
#[test]
fn a_withdrawn_tool_leaves_the_catalog_with_its_reason_and_comes_back_when_reinstalled() {
    let executor = ToolExecutor::new(vec![direct("codemode")]);
    let surface = AgentSurface::new(["codemode"]);

    let removed = executor.withdraw(vec![(
        "codemode".into(),
        "MCP 服务器 demo 已从配置移除".into(),
    )]);
    assert_eq!(removed, vec!["codemode".to_string()]);
    assert!(!executor.tool_names().contains(&"codemode".to_string()));
    assert!(executor.definitions_for(&surface).is_empty());
    assert_eq!(
        executor.withdrawn_reason("codemode").as_deref(),
        Some("MCP 服务器 demo 已从配置移除")
    );

    assert_eq!(
        executor.install(vec![direct("codemode")]),
        vec!["codemode".to_string()]
    );
    assert_eq!(names(executor.definitions_for(&surface)), vec!["codemode"]);
    assert!(executor.withdrawn().is_empty());
}

/// 已经有的名字不换：在跑的 Run 的能力面里那个名字指的就是它。
#[test]
fn installing_an_existing_name_changes_nothing() {
    let executor = ToolExecutor::new(vec![direct("read")]);
    assert!(executor.install(vec![direct("read")]).is_empty());
}

/// 模型的工具表只有 `codemode`（`docs/lean.md` §2.1）：能力面里的其余工具——内置的、MCP 的，
/// 不论声明为 direct 还是 codemode——都留在能力面里（脚本调得到、`tool://` 读得到），但不进 schema。
#[test]
fn the_models_tool_table_is_codemode_alone_whatever_the_surface_holds() {
    let executor = ToolExecutor::new(vec![
        direct("read"),
        direct("bash"),
        direct("edit"),
        direct("rg"),
        direct("write"),
        direct("task"),
        direct("codemode"),
        direct("mcp__demo__echo"),
        Arc::new(Named {
            name: "mcp__demo__bump",
            exposure: ToolExposure::Codemode,
        }),
    ]);
    let all = [
        "read",
        "bash",
        "edit",
        "rg",
        "write",
        "task",
        "codemode",
        "mcp__demo__echo",
        "mcp__demo__bump",
    ];
    let surface = AgentSurface::new(all);
    assert_eq!(names(executor.definitions_for(&surface)), vec!["codemode"]);
    assert_eq!(
        names(executor.callable_definitions_for(&surface)),
        all.to_vec()
    );
    // 能力面里没有 codemode：模型就没有工具。
    let without = AgentSurface::new(["read", "bash"]);
    assert!(executor.definitions_for(&without).is_empty());
    // 没接 codemode 的 worker 时服务器段也不列 MCP 组。
    assert!(executor.namespaces_for(&surface).is_empty());
}

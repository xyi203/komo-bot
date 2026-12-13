//! 能力面与工具表（`AgentHooks::tools` / `setup` 的工具部分）。
//!
//! - **能力面**：Profile 在**当前**工具目录里挑出来的那份（`komo_agent::surface_of`）。目录 =
//!   执行器此刻装着的工具，加上撤掉的名字（热重载删掉的 MCP 服务器：名字留在能力面里，模型
//!   再调时拿到"为什么没了"，而不是一句"没有这个工具"）与 Profile 点名、但服务器还没连上的
//!   MCP 工具。
//! - **MCP 有超时地等连上**：能力面里有、目录里还没有的 MCP 工具，先等那几台服务器第一次连上
//!   （`ToolExecutor::await_mcp`，至多 `STARTUP_WAIT`）；连上的挂进目录，没着落的放桩，桩的
//!   `prepare` 报原因（"还没连上" / "连接失败" / "要登录"）。
//! - **fresh 任务会话**去掉 `task`（深度只有一层，runtime 的编排里还有第二道）与 `monitor` /
//!   `monitor_stop`。**fork 任务保留父的能力面**：工具声明在提示缓存的最前面，去掉一个就整段
//!   缓存作废，而 fork 存在的理由就是共用父的前缀；runtime 照样拒绝任务里再派任务。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::{OutputWriter, Tool, ToolOutputStore};
use komo_kernel::types::plan::ExecutionPlan;
use komo_kernel::types::surface::AgentSurface;
use komo_kernel::types::tool::{
    ToolContext, ToolDefinition, ToolError, ToolExposure, ToolNamespace, ToolOutput,
};
use komo_runtime::durable::harness::{HookError, ToolSet};

use super::env;
use super::setup::Resolved;
use crate::service::state::GatewayState;

/// 撤掉 / 没连上的工具的桩：名字还在能力面里，模型调它就拿到原因。不进模型的 schema（声明里
/// 本来就没有它：撤掉之后的下一次系统段规划把它从已展示的工具里删掉）。
struct WithdrawnTool {
    name: String,
    reason: String,
}

#[async_trait]
impl Tool for WithdrawnTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.clone(),
            description: self.reason.clone(),
            parameters: serde_json::json!({ "type": "object" }),
        }
    }

    async fn prepare(
        &self,
        _args: serde_json::Value,
        _ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        Err(ToolError::Failed {
            message: self.reason.clone(),
        })
    }

    async fn execute(
        &self,
        _plan: ExecutionPlan,
        _ctx: &ToolContext,
        _sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::Failed {
            message: self.reason.clone(),
        })
    }

    fn exposure(&self) -> ToolExposure {
        ToolExposure::Codemode
    }
}

/// 按当前目录与配置算这个 conversation 的能力面。
pub(crate) fn surface_for(
    config: &ConfigSnapshot,
    resolved: &Resolved,
    catalog: &[String],
) -> AgentSurface {
    komo_agent::surface_of(
        &resolved.profile,
        catalog,
        &crate::bot_files::bot_dir_of(config, &resolved.agent_id).join("bot.toml"),
    )
}

/// 这个 conversation 此刻能调的外部服务：能力面里、执行器此刻装着的工具所属的组（一台 MCP 服务器
/// 一个），按名字排、去重。系统提示的 `services` 段与会话中途的服务变更提示都用它，两边口径一致。
/// 撤掉 / 还没连上的服务器不算（桩没有组）。
pub(super) fn services(tools: &ToolSet) -> Vec<ToolNamespace> {
    if tools.get("codemode").is_none() {
        return Vec::new();
    }
    let mut found: BTreeMap<String, ToolNamespace> = BTreeMap::new();
    for name in tools.surface().names() {
        if let Some(namespace) = tools.get(name).and_then(|tool| tool.namespace()) {
            found.entry(namespace.name.clone()).or_insert(namespace);
        }
    }
    found.into_values().collect()
}

type Registry = Arc<BTreeMap<String, Arc<dyn Tool>>>;
pub(crate) type Resources = Arc<BTreeMap<String, komo_kernel::types::resource::ToolResource>>;

pub(super) struct Catalog {
    source: Registry,
    surface: AgentSurface,
    tools: Registry,
    resources: Resources,
}

pub(crate) fn tool_resources(present: &Registry, surface: &AgentSurface) -> Resources {
    let mut found = BTreeMap::new();
    for name in surface.names() {
        let Some(tool) = present.get(name) else {
            continue;
        };
        let definition = tool.definition();
        let summary = definition
            .description
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(160)
            .collect();
        found.insert(
            name.clone(),
            komo_kernel::types::resource::ToolResource {
                summary,
                doc: tool.doc().unwrap_or(definition.description),
                schema: definition.parameters,
            },
        );
    }
    Arc::new(found)
}

/// 组 `ToolSet`：能力面、工具实现（含桩）与执行环境。
pub(super) async fn build(
    state: &Arc<GatewayState>,
    config: &ConfigSnapshot,
    resolved: &Resolved,
    outputs: Arc<dyn ToolOutputStore>,
    cache: &std::sync::Mutex<Option<Catalog>>,
) -> Result<ToolSet, HookError> {
    let executor = &state.tool_executor;
    let mut catalog = executor.tool_names();
    let withdrawn = executor.withdrawn();
    catalog.extend(withdrawn.keys().cloned());
    // Profile 点名了、目录里还没有的 MCP 工具：留在能力面里等服务器（等不到就放桩说原因），
    // 而不是被 `surface_of` 当成"未知名字"丢掉。
    if let Some(listed) = &resolved.profile.tools {
        for name in listed {
            if name.starts_with("mcp__") && !catalog.contains(name) {
                catalog.push(name.clone());
            }
        }
    }
    let surface = surface_for(config, resolved, &catalog);

    // 能力面里有、目录里还没有的 MCP 工具：有超时地等（至多 `STARTUP_WAIT`）。
    let unresolved = executor.await_mcp(surface.names()).await;

    let present = executor.tools();
    // install / withdraw 都会发布新的 Arc。只缓存目录和能力面，环境与未连上服务器的原因每次现算。
    let (mut tools, resources) = {
        let mut guard = cache.lock().expect("工具目录缓存");
        let hit = guard
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(&c.source, &present) && c.surface == surface);
        if !hit {
            let tools = present
                .iter()
                .filter(|(name, _)| surface.allows(name))
                .map(|(name, tool)| {
                    (
                        name.clone(),
                        crate::service::changes::Recording::wrap(tool.clone(), state),
                    )
                })
                .collect();
            *guard = Some(Catalog {
                source: present.clone(),
                surface: surface.clone(),
                tools: Arc::new(tools),
                resources: tool_resources(&present, &surface),
            });
        }
        tracing::debug!(hit, tools = surface.names().len(), "装配工具目录");
        let cached = guard.as_ref().unwrap();
        (cached.tools.clone(), cached.resources.clone())
    };
    let reasons: BTreeMap<&str, &str> = withdrawn
        .iter()
        .map(|(name, reason)| (name.as_str(), reason.as_str()))
        .chain(
            unresolved
                .iter()
                .map(|(name, reason)| (name.as_str(), reason.as_str())),
        )
        .collect();
    for name in surface.names() {
        if present.contains_key(name.as_str()) {
            continue;
        }
        if let Some(reason) = reasons.get(name.as_str()) {
            Arc::make_mut(&mut tools).insert(
                name.clone(),
                Arc::new(WithdrawnTool {
                    name: name.clone(),
                    reason: (*reason).to_owned(),
                }),
            );
        }
    }

    let mut env = env::build(state, config, resolved, outputs, resources);
    env::inherit(state, resolved, &mut env).await?;
    Ok(ToolSet::from_catalog(tools, surface, env))
}

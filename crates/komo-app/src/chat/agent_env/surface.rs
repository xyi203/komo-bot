//! 能力面：Profile 在**当前**工具目录里挑出来的那份（`crate::agent::surface_of`），以及它对应的
//! `tool://` 资源。钩子的工具表（`runtime::hooks::tools`）与 `!` 命令直跑（`chat::submit::shell`）
//! 要同一份口径。

use std::collections::BTreeMap;
use std::sync::Arc;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::Tool;
use komo_kernel::types::surface::AgentSurface;

use super::Resolved;

pub(crate) type Registry = Arc<BTreeMap<String, Arc<dyn Tool>>>;
pub(crate) type Resources = Arc<BTreeMap<String, komo_kernel::types::resource::ToolResource>>;

/// 按当前目录与配置算这个 conversation 的能力面。
pub(crate) fn surface_for(
    config: &ConfigSnapshot,
    resolved: &Resolved,
    catalog: &[String],
) -> AgentSurface {
    let mut surface = crate::agent::surface_of(
        &resolved.profile,
        catalog,
        &crate::bot_files::bot_dir_of(config, &resolved.agent_id).join("bot.toml"),
    );
    if !config.acp.values().any(|agent| agent.enabled) {
        let names = surface.names().iter();
        surface = AgentSurface::new(
            names
                .filter(|name| *name != crate::agent::AGENT_TOOL)
                .cloned(),
        );
    }
    let profile = &resolved.profile;
    let servers = config.mcp.keys();
    let off: Vec<&String> = servers
        .filter(|server| !config.app_usable(profile, server))
        .chain(&profile.apps_off)
        .collect();
    if off.is_empty() {
        return surface;
    }
    let usable = |name: &&String| !off.iter().any(|app| komo_tools::mcp::claims(app, name));
    AgentSurface::new(surface.names().iter().filter(usable).cloned())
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

//! 能力面选择：Profile 在工具目录里挑出来的那一份（`docs/komo_bot.md` §4 末）。
//!
//! 受理时（冻结快照）与没有快照时的兜底装配共用这里——"目录里没有的名字不算数"这句话
//! 只有一处说得准。

use komo_kernel::types::agent::AgentProfile;
use komo_kernel::types::surface::AgentSurface;

/// Bot 操作 Komo 自己的工具（`runtime::bot_tools`）。
pub const BOT_TOOLS: [&str; 4] = ["memory", "item", "task", "context"];

/// 把活交给别的 agent 的工具（`runtime::agents`）。
pub const AGENT_TOOL: &str = "agent";

/// 由外部 agent 驱动的对话里唯一的工具：一次调用 = 它的一整轮（`docs/acp.md` §6）。不在工具目录里。
pub const TURN_TOOL: &str = "agent_turn";

/// 一份 Profile 在**这份工具目录**里挑出来的能力面。
///
/// 目录里没有的名字**不算数**，而且必须报出来：静默采纳一份写错的配置，等于让操作者以为
/// 某个工具给了、其实没给。
pub fn surface_of(
    profile: &AgentProfile,
    catalog: &[String],
    file: &std::path::Path,
) -> AgentSurface {
    let (mut surface, unknown) = profile.surface(catalog);
    // 这几样以前是 `komo` 命令，有 bash 就能用；只点名了 bash 的 Profile 不该因此少掉记忆和事项。
    if surface.allows("bash") {
        let own = catalog
            .iter()
            .filter(|name| BOT_TOOLS.contains(&name.as_str()));
        surface = AgentSurface::new(surface.names().iter().chain(own).cloned());
    }
    if !unknown.is_empty() {
        tracing::warn!(
            file = %file.display(),
            agent = %profile.id,
            unknown = %unknown.join("、"),
            catalog = %catalog.join("、"),
            "`[agents]` 里写了工具目录里没有的名字，它们不算数（能力面只留真的装着的那些）"
        );
    }
    surface
}

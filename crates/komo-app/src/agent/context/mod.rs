//! 系统段装配（`docs/agent.md` §5）：`ContextInput` → 按段的系统提示。
//!
//! "对于这个 Agent、这个时刻，系统提示里有什么"的答案只有一处，就是 [`system_sections`]。它是
//! 纯函数：**相同 `ContextInput` 产出相同的段**，没有 I/O、没有失败路径。Gateway 负责把需要
//! I/O 才能获得的事实凑齐，传进来的必须已经是**读到的正文**，不是"去哪读"的指针。
//! 回放消息不在这里：新存储的上下文由 kernel 的 `durable` 从 entry 推出来。

pub mod compaction;
pub mod items;
mod prompt;

use std::path::PathBuf;

use komo_kernel::types::agent::ProjectFile;
use komo_kernel::types::delegate::DelegateContract;
use komo_kernel::types::tool::ToolNamespace;

pub use prompt::{
    AGENT_TOOLS, DEFAULT_SOUL_TEMPLATE, NAME_UPDATE_HEAD, PROJECT_UPDATE_HEAD, PromptFacts,
    SECTION_BASE, SECTION_MEMORY_FILE, SECTION_PROJECT, SECTION_SERVICES, SECTION_SHARED_MEMORY,
    SECTION_SKILLS, SECTION_SOUL, SERVICES_UPDATE_HEAD, TASK_MODE_BLOCK, agent_base,
    first_run_block, identity, is_soul_empty_or_template, soul_fill_in_block,
    soul_needs_how_i_work,
};

/// 一次装配所需的**全部事实**（`docs/agent.md` §5）。
///
/// 身份里的模型、能力面、记忆作用域不进来：它们决定的是请求的 model、tool definitions 和召回
/// 范围，都在 I/O 阶段用掉了，装配用不到。
pub struct ContextInput {
    /// 这个 bot 的名字（`AgentConfig::display_name`）。
    pub bot_name: String,
    /// 项目规范文件（`AGENTS.md` 等，已从冻结快照指向的 payload 读回），外层在前。
    /// 空 = 没有。
    pub project_files: Vec<ProjectFile>,
    /// 解析过的真实工作目录。
    pub workspace: PathBuf,
    /// skills 的搜索目录（按优先级）；主 Agent 的 `base` 里只说一句"skills 在哪几个目录"，不再列
    /// 目录行。空 = 没有这一句。
    pub skills_dirs: Vec<String>,
    /// 这个 Agent 的 `{bot_dir}`（`SOUL.md`、`MEMORY.md` 所在，`docs/lean.md` §7.9）。
    pub bot_dir: PathBuf,
    /// 脚本能调的外部服务（能力面里的工具所属的组，一台 MCP 服务器一个）；空 = 没有 `services` 段。
    pub services: Vec<ToolNamespace>,
    /// `SOUL.md` 的正文（已读回）；没有或空白 = 没有 `soul` 段。worker 不带（网关传 `None`）。
    pub soul_file: Option<String>,
    /// 共享记忆（「关于用户」）的正文；没有或空白 = 没有 `shared_memory` 段。
    pub shared_memory: Option<String>,
    /// `MEMORY.md` 的正文（已读回）；没有或空白 = 没有 `memory_file` 段。
    pub memory_file: Option<String>,
    /// 这是 `task` / `worker` 派出的 fresh 任务会话：`base` 段末尾补 [`TASK_MODE_BLOCK`]（中途没人能回答）。
    /// fork 任务不走这里，它沿用父的段。
    pub background_task: bool,
    /// 这是「主动看看」（Look around）的只读定时巡检：不带写 `SOUL.md` / `MEMORY.md` 的维护规则。
    pub look_around: bool,
    /// `base` 里写出的几个数与本机事实（脚本超时、压缩阈值、有没有 rg）。
    pub facts: PromptFacts,
}

/// 系统提示按段交回 `(key, 正文)`（新存储的 `komo.system` entry 按段名补丁，
/// `docs/storage-durable-d5.md` §6）：`base` / `services` / `soul` / `project` / `shared_memory` / `memory_file`，空的段不出现，
/// 用 `"\n\n"` 连起来就是完整的系统提示。
pub fn system_sections(input: &ContextInput) -> Vec<(String, String)> {
    prompt::sections(
        &input.bot_name,
        &input.workspace,
        input.background_task,
        input.look_around,
        &input.project_files,
        &input.skills_dirs,
        &input.bot_dir,
        &input.services,
        input.soul_file.as_deref(),
        input.shared_memory.as_deref(),
        input.memory_file.as_deref(),
        &input.facts,
    )
}

/// `worker` 带契约时补在任务后面的那一段。
/// 新 harness 的 `OrchestrationHooks::contract_block` 直接调它，两处文字不会漂。
pub fn task_contract_block(contract: &DelegateContract) -> String {
    prompt::task_contract_block(contract)
}

/// 这些项目规范文件渲染成的系统段正文（`project` 段）；一份都没有是 `None`。网关拿它与已展示的
/// `project` 段比，看规范文件是不是在会话中改过（改过就补 [`project_update_block`]）。
pub fn project_section(files: &[ProjectFile]) -> Option<String> {
    prompt::project_block(files)
}

/// 会话里规范改过之后补在任务后面的那一块。
pub fn project_update_block(files: &[ProjectFile]) -> String {
    prompt::project_update_block(files)
}

/// 这些服务渲染成的系统段正文（`services` 段）；一个都没有是 `None`。网关拿它与已展示的
/// `services` 段比，看服务清单是不是在会话中变了（变了就补 [`services_update_block`]）。
pub fn services_section(services: &[ToolNamespace]) -> Option<String> {
    prompt::services_block(services)
}

/// 会话里服务清单变了之后补在输入后面的那一块。
pub fn services_update_block(services: &[ToolNamespace]) -> String {
    prompt::services_update_block(services)
}

/// 已展示的 `base` 里写的是不是这个名字；不是就补 [`name_update_block`]。
pub fn base_names(base: &str, bot_name: &str) -> bool {
    prompt::base_names(base, bot_name)
}

/// 改名之后补在输入后面的那一块。
pub fn name_update_block(bot_name: &str) -> String {
    prompt::name_update_block(bot_name)
}

/// 从已渲染的 `soul` / `shared_memory` / `memory_file` 系统段里取出文件正文（去掉第一行标题）。
pub fn file_section_body(section: &str) -> &str {
    section.split_once('\n').map_or("", |(_, body)| body.trim())
}

#[cfg(test)]
mod tests;

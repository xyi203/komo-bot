//! 系统段（`AgentSetup.sections`）：模型每次请求前看到的系统提示的来源。
//!
//! 新存储的系统提示是 `komo.system` entry 回放出来的**补丁**（`harness/system.rs`）：钩子每轮
//! 把"期望的段"交回去，runtime 与已展示的比，没变就什么都不写（前缀字节不动、提示缓存照样
//! 命中）。段的文字全部来自 `komo_agent::context::system_sections`；key 与次序：
//!
//! `instructions`（Profile 的身份指令）→ `base`（lean 环境描述，`docs/lean.md` §4.2）→
//! `services`（脚本能调的外部服务，每个一行；中途变了由 `services_sync` 补提示，段本身不换）→
//! `soul`（`{bot_dir}/SOUL.md` 的正文，只有主会话带，worker 没有）→
//! `project`（`AGENTS.md` 等）→ `shared_memory`（共享记忆「关于用户」，所有 bot 共用）→
//! `memory_file`（`{bot_dir}/MEMORY.md` 的正文，`docs/lean.md` §7.9）。
//!
//! 召回的记忆不在系统提示里：每个 Run 一条召回块追加在输入之后（`recall.rs`，`docs/memory.md`
//! §9.4）。升级前的会话里钉着的 `memory` 段，下一次请求时由补丁去掉。
//!
//! # 一个 head 内钉住已展示的段，能力变化时只更新相关提示
//!
//! 已经展示过一份基线（`replay_sections(context)` 不空）时，除工具权限提示外都用已展示的那份，不再现读磁盘、
//! 不再重渲：Profile 的身份指令、工作目录、规范文件、skills 目录变了，都要等下一次 head（`/new`、
//! 压缩）才换，否则每次变化都打掉整段前缀缓存（退避重发的请求也不会带上期间的变化）。规范文件变了
//! 的事由 `submit.rs` 把 `project_update_block` 补进下一条输入（W1c）。升级前钉着的 `skills` 段按
//! 已展示的原样沿用，下一个 head 之后不再出现。`MEMORY.md` 同样：文档变了，下一个 head 才进提示
//! （`SOUL.md`、共享记忆同理；每次装配都先把被直接改过的投影文件校回库里的样子，见 `bot_files`）。
//!
//! **fork 任务**返回 `replay_sections(context)` 的全部：fork 的 conversation 一开头就带着父的
//! `komo.system` entry，段原样沿用——首请求与父的上一次请求逐字节同前缀。

use komo_agent::context::{
    ContextInput, PromptFacts, SECTION_BASE, SECTION_MEMORY_FILE, SECTION_PROJECT,
    SECTION_SERVICES, SECTION_SHARED_MEMORY, SECTION_SKILLS, SECTION_SOUL, system_sections,
};

use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::memory::MemoryScope;
use komo_runtime::durable::harness::{PromptSection, ToolSet};

use super::setup::Resolved;
use crate::service::state::GatewayState;

pub(super) fn project(state: &GatewayState, resolved: &Resolved) {
    let files = state.bot_files(&resolved.agent_id);
    let shared = state.shared_files();
    if !resolved.is_fork() {
        let fixed = files.project() + shared.project();
        if fixed > 0 {
            tracing::info!(agent = %resolved.agent_id, fixed, "投影文件被直接改过，已按库里的写回");
        }
    }
}

pub(super) fn build(
    state: &GatewayState,
    resolved: &Resolved,
    mut shown: Vec<(String, String)>,
    tools: &ToolSet,
    compact_at: Option<u64>,
) -> Vec<PromptSection> {
    const LIMITED: &str = "当前工具权限：";
    let limited = (!tools.full_script()).then(|| {
        let scope = if tools.get("codemode").is_some() {
            "工具只有一个：codemode。脚本只可使用工具声明中列出的入口。"
        } else {
            "当前没有可调用的工具，请根据已有信息直接回答。"
        };
        let role = if resolved.is_task() {
            "你是后台 worker，完成后把结果交回。"
        } else {
            ""
        };
        format!(
            "你是 komo，跑在用户自己机器上的常驻助手。工作目录 {}。\n{LIMITED}{scope}{role}",
            resolved.workspace.display()
        )
    });
    if shown.is_empty() {
        shown = fresh(state, resolved, tools, compact_at);
    } else if !resolved.is_fork() {
        shown.retain(|(key, text)| {
            !text.is_empty()
                && matches!(
                    key.as_str(),
                    SECTION_BASE
                        | SECTION_SERVICES
                        | SECTION_SOUL
                        | SECTION_PROJECT
                        | SECTION_SHARED_MEMORY
                        | SECTION_MEMORY_FILE
                        | SECTION_SKILLS
                )
        });
    }
    if tools.get("codemode").is_none() {
        shown.retain(|(key, _)| key != SECTION_SERVICES);
    }
    if let Some((_, text)) = shown.iter_mut().find(|(key, _)| key == SECTION_BASE) {
        if let Some(base) = limited {
            *text = base;
        } else if text.contains(LIMITED)
            && let Some((_, base)) = fresh(state, resolved, tools, compact_at)
                .into_iter()
                .find(|(key, _)| key == SECTION_BASE)
        {
            *text = base;
        }
    }
    shown
        .into_iter()
        .map(|(key, text)| PromptSection::new(key, text))
        .collect()
}

fn fresh(
    state: &GatewayState,
    resolved: &Resolved,
    tools: &ToolSet,
    compact_at: Option<u64>,
) -> Vec<(String, String)> {
    let files = state.bot_files(&resolved.agent_id);
    let shared = state.shared_files();
    let project_files = if resolved.profile.project_files {
        crate::service::project_files::discover(&resolved.workspace)
    } else {
        Vec::new()
    };
    let skills_dirs = state
        .skills
        .read()
        .expect("skills 注册表")
        .dirs()
        .iter()
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.display().to_string())
        .collect();
    let input = ContextInput {
        project_files,
        workspace: resolved.workspace.clone(),
        skills_dirs,
        bot_dir: files.dir().to_path_buf(),
        services: super::tools::services(tools),
        // worker 不带 SOUL（`docs/lean.md` §7.9）：身份是 bot 的，worker 只做派给它的事。
        soul_file: (!resolved.is_task()).then(|| files.read_soul()),
        shared_memory: Some(shared.read_memory()),
        memory_file: Some(files.read_memory()),
        background_task: resolved.is_task(),
        look_around: resolved.is_look_around(),
        facts: PromptFacts {
            script_default_secs: tools.env.script.default.as_secs(),
            script_max_secs: tools.env.script.max.as_secs(),
            compact_at_tokens: compact_at.filter(|_| resolved.is_task()),
            rg: rg_installed(),
        },
    };
    system_sections(&input)
}

/// 会话里的 shell 继承 Gateway 的 PATH：PATH 上有可执行的 `rg` 才在提示里教 rg，没有就教 grep。
/// 进程内只查一次（装上 rg 之后重启 Gateway 生效）。
fn rg_installed() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| on_path("rg", std::env::var_os("PATH").as_deref()))
}

fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = path else {
        return false;
    };
    std::env::split_paths(path).any(|dir| {
        std::fs::metadata(dir.join(name))
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod rg_tests {
    use super::on_path;

    /// 只认 PATH 里可执行的同名文件：不可执行的、目录、PATH 外的都不算。
    #[test]
    fn a_tool_counts_as_installed_only_when_an_executable_is_on_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let path = std::env::join_paths([bin.clone()]).unwrap();
        assert!(!on_path("rg", Some(&path)));
        std::fs::write(bin.join("rg"), "#!/bin/sh\n").unwrap();
        assert!(!on_path("rg", Some(&path)), "不可执行");
        std::fs::set_permissions(bin.join("rg"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(on_path("rg", Some(&path)));
        assert!(!on_path("rg", None));
        std::fs::create_dir(bin.join("grep")).unwrap();
        assert!(!on_path("grep", Some(&path)), "目录不算");
    }
}

/// 一个 Agent 的 Profile 此刻放行哪些作用域（操作者在网页上"按这个 bot 搜"用，规则同 [`recall_scopes`]）。
pub(crate) fn profile_recall_scopes(
    profile: &komo_kernel::types::agent::AgentProfile,
) -> Option<Vec<MemoryScope>> {
    scopes_for(profile.memory, &profile.id, profile.memory_scope.as_ref())
}

pub(crate) fn recall_scopes(resolved: &Resolved) -> Option<Vec<MemoryScope>> {
    scopes_for(
        resolved.profile.memory,
        &resolved.agent_id,
        resolved.profile.memory_scope.as_ref(),
    )
}

/// 这一次召回放行哪些作用域（§9.2）；`None` = 这一段不召回。
///
/// `memory = "off"` 不召回；`"private"` 只放行这个 Agent 自己的 `agent:<id>`——**不带
/// Personal**，那是操作者的个人记忆，私有记忆的 Profile 不该碰；`"shared"` 看 Profile
/// 的 `memory_scope`：没写 = **不按作用域过滤**（`RecallQuery::scopes` 空就是"全部"），
/// 写了就只召回那一个，外加 [`MemoryScope::Personal`]——用户资料是**显式共享**的那一份，
/// 每个 Agent 都该看得见。
fn scopes_for(
    mode: MemoryMode,
    agent_id: &str,
    scope: Option<&MemoryScope>,
) -> Option<Vec<MemoryScope>> {
    match mode {
        MemoryMode::Off => None,
        MemoryMode::Private => Some(vec![MemoryScope::Agent {
            agent_id: agent_id.to_string(),
        }]),
        MemoryMode::Shared => {
            let Some(scope) = scope else {
                return Some(Vec::new());
            };
            let mut scopes = vec![scope.clone()];
            if *scope != MemoryScope::Personal {
                scopes.push(MemoryScope::Personal);
            }
            Some(scopes)
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn agent(id: &str) -> MemoryScope {
        MemoryScope::Agent {
            agent_id: id.into(),
        }
    }

    #[test]
    fn recall_scopes_follow_the_memory_mode() {
        assert_eq!(scopes_for(MemoryMode::Off, "helper", None), None);
        // 私有：只有它自己的作用域，Profile 的 `memory_scope` 不参与、Personal 不带。
        assert_eq!(
            scopes_for(MemoryMode::Private, "helper", Some(&MemoryScope::Personal)),
            Some(vec![agent("helper")])
        );
        // 共享：没写 scope = 不按作用域过滤。
        assert_eq!(
            scopes_for(MemoryMode::Shared, "assistant", None),
            Some(vec![])
        );
        let project = MemoryScope::Project {
            project_id: "komo".into(),
        };
        assert_eq!(
            scopes_for(MemoryMode::Shared, "assistant", Some(&project)),
            Some(vec![project, MemoryScope::Personal])
        );
    }
}

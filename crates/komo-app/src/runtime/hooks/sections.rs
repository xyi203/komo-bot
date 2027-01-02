//! 系统段（`AgentSetup.sections`）：模型每次请求前看到的系统提示的来源。
//!
//! 新存储的系统提示是 `komo.system` entry 回放出来的**补丁**（`harness/system.rs`）：钩子每轮
//! 把"期望的段"交回去，runtime 与已展示的比，没变就什么都不写（前缀字节不动、提示缓存照样
//! 命中）。段的文字全部来自 `crate::agent::context::system_sections`；key 与次序：
//!
//! `instructions`（Profile 的身份指令）→ `base`（lean 环境描述，`docs/lean.md` §4.2）→
//! `services`（脚本能调的外部服务，每个一行；中途变了由 `services_sync` 补提示，bot 改名由 `name_sync` 补，段本身不换）→
//! `soul`（`{bot_dir}/SOUL.md` 的正文，只有主会话带，worker 没有）→
//! `project`（`AGENTS.md` 等）→ `shared_memory`（共享记忆「关于用户」，所有 bot 共用）→
//! `memory_file`（`{bot_dir}/MEMORY.md` 的正文，`docs/lean.md` §7.9）。
//!
//! 召回的记忆不在系统提示里：每个 Run 一条召回块追加在输入之后（`recall.rs`）。升级前的会话里钉着的 `memory` 段，下一次请求时由补丁去掉。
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

use crate::agent::context::{
    AGENT_TOOLS, ContextInput, PromptFacts, SECTION_BASE, SECTION_MEMORY_FILE, SECTION_PROJECT,
    SECTION_SERVICES, SECTION_SHARED_MEMORY, SECTION_SKILLS, SECTION_SOUL, agent_base, identity,
    system_sections,
};

use komo_runtime::durable::harness::{PromptSection, ToolSet};

use crate::App;
use crate::chat::agent_env::Resolved;

pub(super) fn project(state: &App, resolved: &Resolved) {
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
    state: &App,
    resolved: &Resolved,
    mut shown: Vec<(String, String)>,
    tools: &ToolSet,
    compact_at: Option<u64>,
    driven: bool,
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
            "{}\n{LIMITED}{scope}{role}",
            identity(&bot_name(state, resolved), &resolved.workspace)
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
    if driven || tools.get("codemode").is_none() {
        shown.retain(|(key, _)| key != SECTION_SERVICES);
    }
    if let Some((_, text)) = shown.iter_mut().find(|(key, _)| key == SECTION_BASE) {
        if driven {
            // 已经展示过的那份钉住，和别的段一样。
            if !text.contains(AGENT_TOOLS) {
                *text = agent_base(
                    &bot_name(state, resolved),
                    &resolved.workspace,
                    state.bot_files(&resolved.agent_id).dir(),
                    &skills_dirs(state, resolved),
                );
            }
        } else if let Some(base) = limited {
            *text = base;
        } else if (text.contains(LIMITED) || text.contains(AGENT_TOOLS))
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

/// 这个 bot 此刻的名字。
pub(super) fn bot_name(state: &App, resolved: &Resolved) -> String {
    let agents = &state.config.current().agent;
    agents.display_name(&resolved.profile).to_owned()
}

fn skills_dirs(state: &App, resolved: &Resolved) -> Vec<String> {
    let own = crate::bot_files::own::skills_dir(state.bot_files(&resolved.agent_id).dir());
    std::iter::once(&own)
        .chain(state.chats().skills.read().expect("skills 注册表").dirs())
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.display().to_string())
        .collect()
}

fn fresh(
    state: &App,
    resolved: &Resolved,
    tools: &ToolSet,
    compact_at: Option<u64>,
) -> Vec<(String, String)> {
    let files = state.bot_files(&resolved.agent_id);
    let shared = state.shared_files();
    let project_files = if resolved.profile.project_files {
        crate::chat::agent_env::project_files::discover(
            &resolved.workspace,
            &state.config.current().start_only.data_dir,
        )
    } else {
        Vec::new()
    };
    let input = ContextInput {
        bot_name: bot_name(state, resolved),
        project_files,
        workspace: resolved.workspace.clone(),
        skills_dirs: skills_dirs(state, resolved),
        bot_dir: files.dir().to_path_buf(),
        services: super::tools::services(state, resolved, tools),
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

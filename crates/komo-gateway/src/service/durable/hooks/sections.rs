//! 系统段（`AgentSetup.sections`）：模型每次请求前看到的系统提示的来源。
//!
//! 新存储的系统提示是 `komo.system` entry 回放出来的**补丁**（`harness/system.rs`）：钩子每轮
//! 把"期望的段"交回去，runtime 与已展示的比，没变就什么都不写（前缀字节不动、提示缓存照样
//! 命中）。段的文字全部来自 `komo_agent::context::system_sections`；key 与次序：
//!
//! `instructions`（Profile 的身份指令）→ `base`（lean 环境描述，`docs/lean.md` §4.2）→
//! `soul`（`{bot_dir}/SOUL.md` 的正文，只有主会话带，worker 没有）→
//! `project`（`AGENTS.md` 等）→ `memory_file`（`{bot_dir}/MEMORY.md` 的正文，`docs/lean.md` §7.9）。
//!
//! 召回的记忆不在系统提示里：每个 Run 一条召回块追加在输入之后（`recall.rs`，`docs/memory.md`
//! §9.4）。升级前的会话里钉着的 `memory` 段，下一次请求时由补丁去掉。
//!
//! # 一个 head 内逐字节不变
//!
//! 已经展示过一份基线（`replay_sections(context)` 不空）时，**所有段都用已展示的那份**，不再现读磁盘、
//! 不再重渲：Profile 的身份指令、工作目录、规范文件、skills 目录变了，都要等下一次 head（`/new`、
//! 压缩）才换，否则每次变化都打掉整段前缀缓存（退避重发的请求也不会带上期间的变化）。规范文件变了
//! 的事由 `submit.rs` 把 `project_update_block` 补进下一条输入（W1c）。升级前钉着的 `skills` 段按
//! 已展示的原样沿用，下一个 head 之后不再出现。`MEMORY.md` 同样：文件变了，下一个 head 才进提示
//! （`SOUL.md` 同理；但每次装配都先把被悄悄删掉的行放回文件，见 `bot_files`）。
//!
//! **fork 任务**返回 `replay_sections(context)` 的全部：fork 的 conversation 一开头就带着父的
//! `komo.system` entry，段原样沿用——首请求与父的上一次请求逐字节同前缀。

use std::sync::Arc;

use komo_agent::context::{
    ContextInput, SECTION_BASE, SECTION_INSTRUCTIONS, SECTION_MEMORY_FILE, SECTION_PROJECT,
    SECTION_SKILLS, SECTION_SOUL, system_sections,
};
use komo_kernel::durable::Message;
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::memory::MemoryScope;
use komo_runtime::durable::harness::system::replay_sections;
use komo_runtime::durable::harness::{HookError, PromptSection};

use super::setup::Resolved;
use crate::bot_files::{BotFiles, bot_dir};
use crate::service::state::GatewayState;

pub(super) fn build(
    state: &Arc<GatewayState>,
    resolved: &Resolved,
    context: &[Message],
) -> Result<Vec<PromptSection>, HookError> {
    let shown = replay_sections(context);
    let files = BotFiles::new(bot_dir(
        &state.snapshot().start_only.data_dir,
        &resolved.agent_id,
    ));
    if !resolved.is_fork() {
        match files.restore_missing() {
            Ok(restored) => {
                for line in restored {
                    tracing::info!(agent = %resolved.agent_id, %line, "MEMORY.md 里被悄悄删掉的一行已放回");
                }
            }
            Err(error) => {
                tracing::warn!(agent = %resolved.agent_id, %error, "MEMORY.md 没能核对被删的行")
            }
        }
    }
    // fork 任务：父的段原样沿用。
    if resolved.is_fork() && !shown.is_empty() {
        return Ok(shown
            .into_iter()
            .map(|(key, text)| PromptSection::new(key, text))
            .collect());
    }
    // 已展示过：这个 head 内的系统提示一个字节都不换。认得的段才留（升级前的 `memory` 段由补丁去掉）。
    if !shown.is_empty() {
        return Ok(shown
            .into_iter()
            .filter(|(key, text)| {
                !text.is_empty()
                    && [
                        SECTION_INSTRUCTIONS,
                        SECTION_BASE,
                        SECTION_SOUL,
                        SECTION_PROJECT,
                        SECTION_MEMORY_FILE,
                        SECTION_SKILLS,
                    ]
                    .contains(&key.as_str())
            })
            .map(|(key, text)| PromptSection::new(key, text))
            .collect());
    }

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
        instructions: resolved.profile.instructions.clone(),
        project_files,
        workspace: resolved.workspace.clone(),
        skills_dirs,
        bot_dir: files.dir().to_path_buf(),
        // worker 不带 SOUL（`docs/lean.md` §7.9）：身份是 bot 的，worker 只做派给它的事。
        soul_file: (!resolved.is_task())
            .then(|| {
                files
                    .read_soul()
                    .map_err(|error| {
                        tracing::warn!(agent = %resolved.agent_id, %error, "读不了 SOUL.md，这个 head 不带它")
                    })
                    .ok()
            })
            .flatten(),
        memory_file: files
            .read_memory()
            .map_err(|error| {
                tracing::warn!(agent = %resolved.agent_id, %error, "读不了 MEMORY.md，这个 head 不带它")
            })
            .ok(),
        background_task: resolved.is_task(),
    };
    Ok(system_sections(&input)
        .into_iter()
        .map(|(key, text)| PromptSection::new(key, text))
        .collect())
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

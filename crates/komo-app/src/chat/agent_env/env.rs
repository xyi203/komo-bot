//! 工具执行环境（`ToolEnv`）：根与挂载、投影、时限、Session 目录上的输出存储与图片读回。
//!
//! 钩子的 `ToolEnv` 与 `!` 命令直跑（`chat::submit::shell`）共用这一份。
//! 这些在旧路径里散在 `GatewaySegments::segment`（`run_roots`、`ResourceMounts`、`call_timeout`、
//! `detach_after`）；这里按同一个口径复制一份——**不能由模型参数提升**（§4）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::ToolOutputStore;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::resource::{InheritedFiles, ResourceMounts, ResourceUri, output_file_path};
use komo_kernel::types::tool::WorkspaceRoot;
use komo_llm::{ImageLoadError, ImageRef, ImageResolver};
use komo_runtime::durable::harness::{ScriptLimits, ToolEnv};
use komo_store::SessionPaths;
use komo_tools::tools::paths;

use super::Resolved;
use crate::chat::Chats;

/// 一条 Run 能用哪些根。
///
/// 除了工作目录，还有**这个 Session 自己的输出与产物**（只读）：模型看到的每条
/// `tool.result` 都写着"完整输出在哪"，那条路径必须真能读——否则那句提示就是一根死链
/// （§8.3「当前 Session 获授权的输出可通过 `read` 只读访问」）。
///
/// **只读**是标注（`writable: false`）；真正拦住写的是 §8.10 第 4 条——`sessions/` 在
/// `write` / `edit` 的受保护名单里，写它一律 `Denied`（§7 唯一的硬限制）。
///
/// 根与目标必须在同一套坐标系里：这里用 `real_root` 解掉符号链接，工具解析目标时走的也
/// 是它（macOS 上 `/var` → `/private/var`，字面前缀匹配会全落空）。
pub(super) fn run_roots(
    sessions_dir: Option<&std::path::Path>,
    session: &SessionId,
    cwd: PathBuf,
    skill_dirs: &[PathBuf],
    bot_dir: Option<(PathBuf, bool)>,
) -> Vec<WorkspaceRoot> {
    let mut roots = vec![WorkspaceRoot {
        path: cwd,
        writable: true,
        label: "workspace".into(),
    }];
    // `{bot_dir}`（`SOUL.md`、`MEMORY.md`、`memory/`）：主会话在正常对话里直接写，所以可写；
    // worker、`look-around` 和 `read-only` 档标成只读（`writable: false`），`edit` 与
    // `bwrap` 据此拒绝修改（`docs/lean.md` §7.9）。
    if let Some((dir, writable)) = bot_dir {
        roots.push(WorkspaceRoot {
            path: paths::real_root(&dir),
            writable,
            label: "bot".into(),
        });
    }
    // §5.6：skill 目录是**只读根**——模型用 `read` / shell 读 SKILL.md。
    for dir in skill_dirs {
        roots.push(WorkspaceRoot {
            path: paths::real_root(dir),
            writable: false,
            label: "skill".into(),
        });
    }
    let Some(sessions_dir) = sessions_dir else {
        return roots;
    };
    let paths = komo_store::SessionPaths::new(sessions_dir, session);
    for (path, label) in [
        (paths.tool_output(), "session-output"),
        (paths.artifacts(), "session-artifacts"),
    ] {
        roots.push(WorkspaceRoot {
            path: paths::real_root(&path),
            writable: false,
            label: label.into(),
        });
    }
    roots
}

/// 图片引用 `{mime, path, hash}` 的 `path` 相对 Session 目录（§3.5）：读 `sessions/{uuid}/<path>`。
struct SessionImages {
    inherited: Arc<InheritedFiles>,
    paths: SessionPaths,
}

impl ImageResolver for SessionImages {
    fn load(&self, image: &ImageRef) -> Result<Vec<u8>, ImageLoadError> {
        let fail = |reason: String| ImageLoadError {
            path: image.path.clone(),
            reason,
        };
        let path = self
            .paths
            .resolve(&image.path)
            .map_err(|error| fail(error.to_string()))?;
        if !path.exists()
            && let Some((source, Some(hash))) =
                self.inherited.get(std::path::Path::new(&image.path))
        {
            if image.hash.is_empty()
                || hash != &image.hash
                || source.canonicalize().ok().as_ref() != Some(source)
            {
                return Err(fail("父会话图片引用已失效".into()));
            }
            return std::fs::read(source).map_err(|error| fail(error.to_string()));
        }
        std::fs::read(path).map_err(|error| fail(error.to_string()))
    }
}

pub(crate) fn build(
    chats: &Chats,
    config: &ConfigSnapshot,
    resolved: &Resolved,
    outputs: Arc<dyn ToolOutputStore>,
    tools: super::surface::Resources,
) -> ToolEnv {
    let session: &SessionId = &resolved.session;
    let sessions_dir = &config.paths.sessions_dir;
    let cwd = resolved.workspace.clone();
    let skills = chats.skills.read().expect("skills 注册表");
    let skill_dirs = skills.dirs().to_vec();
    let skills_off = skills.hidden_dirs(&resolved.profile.skills_off);
    let look_around = resolved.is_look_around();
    // `{bot_dir}` 对谁都是只读根：文档存在库里，目录里是投影（`docs/memory-redesign.md` §4），
    // 改走 `tools.memory` / `memory.write`，权限由 Gateway 按会话判断。bwrap 只绑存在的目录，先建出来。
    let bot_dir_path = crate::bot_files::bot_dir_of(&config, &resolved.agent_id);
    if let Err(error) = std::fs::create_dir_all(&bot_dir_path) {
        tracing::warn!(%error, dir = %bot_dir_path.display(), "建不了 {{bot_dir}}");
    }
    let own_skills = crate::bot_files::own::skills_dir(&bot_dir_path);
    let roots = run_roots(
        Some(sessions_dir),
        session,
        cwd.clone(),
        &skill_dirs,
        Some((bot_dir_path, false)),
    );

    // 资源入口的挂载点：`artifact://` 的会话根来自这个 Session，`skill://` 是 skill 根，`tool://` 是这次的能力面。
    let session_paths = SessionPaths::new(sessions_dir, session);
    let mounts = ResourceMounts {
        inherited: Default::default(),
        session_root: Some(paths::real_root(session_paths.root())),
        // 它自己的在最前：同名时用自己的。`skills_off` 只管共用的那份
        skill_dirs: std::iter::once(&own_skills)
            .chain(&skill_dirs)
            .filter(|dir| dir.is_dir())
            .map(|dir| paths::real_root(dir))
            .collect(),
        skills_off,
        tools,
    };
    drop(skills);

    let sandbox = if look_around {
        komo_kernel::types::agent::SandboxMode::ReadOnly
    } else {
        resolved.profile.sandbox
    };
    let conversation = resolved.is_conversation();
    let detach_after = (config.execution.detach_after_secs > 0 && conversation)
        .then(|| Duration::from_secs(config.execution.detach_after_secs));
    ToolEnv {
        session: session.clone(),
        source: PlanSource::Interactive {
            session: session.clone(),
        },
        cwd,
        roots,
        mounts,
        projection: config.execution.projection(),
        call_timeout: Duration::from_secs(config.execution.call_timeout_secs),
        // 只有对话会话转后台：任务会话、cron 没有"这条会话等着用户说话"的问题（`docs/slim.md` §5）。
        detach_after,
        // 用户插话的旗子：只有对话会话会转后台，也只有它们会被插话顶到。
        interjected: conversation.then(|| chats.base.durable.interjection(resolved.conversation)),
        conversation,
        outputs,
        images: Some(Arc::new(SessionImages {
            paths: session_paths,
            inherited: Default::default(),
        })),
        sandbox,
        look_around,
        script: ScriptLimits::for_session(
            resolved.is_task(),
            if resolved.is_task() {
                config.execution.worker_script_timeout_max_secs
            } else {
                config.execution.script_timeout_max_secs
            },
        ),
    }
}

pub(crate) async fn inherit(
    chats: &Chats,
    resolved: &Resolved,
    env: &mut ToolEnv,
) -> Result<(), komo_runtime::durable::harness::HookError> {
    use komo_kernel::durable::{Content, ContentBlock, Message};
    use komo_runtime::durable::harness::HookError;
    let Some(parent) = resolved.parent.as_deref().filter(|_| resolved.is_fork()) else {
        return Ok(());
    };
    let Some(root) = env.mounts.session_root.as_ref() else {
        return Ok(());
    };
    let core = &chats.base.durable;
    let cached = core
        .fork_files
        .lock()
        .unwrap()
        .get(&resolved.conversation)
        .cloned();
    let inherited = if let Some(files) = cached {
        files
    } else {
        let fork = core
            .storage
            .conversation(resolved.conversation)
            .await
            .map_err(|e| HookError::Failed(e.to_string()))?
            .and_then(|c| c.parent)
            .filter(|p| p.conversation == parent.conversation)
            .ok_or_else(|| HookError::Failed("找不到后台任务的分叉点".into()))?;
        let (entries, view) = core
            .engine
            .context_range(fork.conversation, fork.at)
            .await
            .map_err(|e| HookError::Failed(e.to_string()))?;
        let paths = SessionPaths::new(
            root.parent()
                .ok_or_else(|| HookError::Failed("无效的会话目录".into()))?,
            &parent.session,
        );
        let mut files = InheritedFiles::new();
        let mut grant = |relative: &str, hash: Option<String>| {
            if let Ok(path) = paths.resolve(relative) {
                files.entry(relative.into()).or_insert((path, hash));
            }
        };
        for (id, messages) in view.entries.iter().zip(&view.contributions) {
            for message in messages {
                let blocks = match message {
                    Message::User(user) => match &user.content {
                        Content::Blocks(blocks) => blocks,
                        _ => continue,
                    },
                    Message::ToolResult(result) => &result.content,
                    _ => continue,
                };
                for block in blocks {
                    if let ContentBlock::Image { extra } = block
                        && let Some(image) = ImageRef::from_extra(extra)
                        && !image.hash.is_empty()
                    {
                        grant(&image.path, Some(image.hash));
                    }
                }
            }
            if !messages.iter().any(|m| matches!(m, Message::ToolResult(_))) {
                continue;
            }
            let Ok(index) = entries.binary_search_by_key(id, |entry| entry.id) else {
                continue;
            };
            let Some(data) = entries[index]
                .data
                .as_ref()
                .filter(|_| entries[index].kind == "komo.tool-result")
            else {
                continue;
            };
            for value in ["output", "stdout", "stderr"]
                .iter()
                .filter_map(|k| data.get(*k))
                .chain(data["artifacts"].as_array().into_iter().flatten())
            {
                if let Ok(file) =
                    serde_json::from_value::<komo_kernel::types::refs::ContentRef>(value.clone())
                {
                    grant(&file.path, Some(file.hash.to_string()));
                }
            }
            for uri in data["nestedOutputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
            {
                if let Ok(uri) = ResourceUri::parse(uri)
                    && let Some(relative) = output_file_path(std::path::Path::new(""), &uri)
                    && let Some(path) = relative.to_str()
                {
                    grant(path, None);
                }
            }
        }
        let files = Arc::new(files);
        let mut cache = core.fork_files.lock().unwrap();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(resolved.conversation, files.clone());
        files
    };
    env.mounts.inherited = inherited.clone();
    env.images = Some(Arc::new(SessionImages {
        paths: SessionPaths::at(root),
        inherited,
    }));
    Ok(())
}

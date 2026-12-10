//! 工具执行环境（`ToolEnv`）：根与挂载、投影、时限、Session 目录上的输出存储与图片读回。
//!
//! 这些在旧路径里散在 `GatewaySegments::segment`（`run_roots`、`ResourceMounts`、`call_timeout`、
//! `detach_after`）；这里按同一个口径复制一份——**不能由模型参数提升**（§4）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::traits::ToolOutputStore;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::resource::ResourceMounts;
use komo_kernel::types::tool::WorkspaceRoot;
use komo_llm::{ImageLoadError, ImageRef, ImageResolver};
use komo_runtime::durable::harness::{ScriptLimits, ToolEnv};
use komo_store::SessionPaths;
use komo_tools::tools::paths;

use super::setup::Resolved;
use crate::service::state::GatewayState;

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
        std::fs::read(path).map_err(|error| fail(error.to_string()))
    }
}

pub(crate) fn build(
    state: &GatewayState,
    config: &ConfigSnapshot,
    resolved: &Resolved,
    outputs: Arc<dyn ToolOutputStore>,
) -> ToolEnv {
    let session: &SessionId = &resolved.session;
    let sessions_dir = &config.paths.sessions_dir;
    let cwd = resolved.workspace.clone();
    let skills = state.skills.read().expect("skills 注册表");
    let skill_dirs = skills.dirs().to_vec();
    let look_around = resolved.is_look_around();
    // `{bot_dir}` 对谁都是只读根：文档存在库里，目录里是投影（`docs/memory-redesign.md` §4），
    // 改走 `komo memory` / `komo soul`，权限由 Gateway 按会话判断。bwrap 只绑存在的目录，先建出来。
    let bot_dir_path = crate::bot_files::bot_dir_of(&config, &resolved.agent_id);
    if let Err(error) = std::fs::create_dir_all(&bot_dir_path) {
        tracing::warn!(%error, dir = %bot_dir_path.display(), "建不了 {{bot_dir}}");
    }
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
        session_root: Some(paths::real_root(session_paths.root())),
        skill_dirs: skill_dirs
            .iter()
            .filter(|dir| dir.is_dir())
            .map(|dir| paths::real_root(dir))
            .collect(),
        tools: Arc::new(super::tools::tool_resources(state, resolved)),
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
        // 只有对话会话转后台：任务会话、cron 没有"这条会话等着用户说话"的问题（`docs/monitor.md` §8）。
        detach_after,
        // 用户插话的旗子：只有对话会话会转后台，也只有它们会被插话顶到。
        interjected: conversation.then(|| state.durable.interjection(resolved.conversation)),
        conversation,
        outputs,
        images: Some(Arc::new(SessionImages {
            paths: session_paths,
        })),
        sandbox,
        look_around,
        script: ScriptLimits {
            max: Duration::from_secs(if resolved.is_task() {
                config.execution.worker_script_timeout_max_secs
            } else {
                config.execution.script_timeout_max_secs
            }),
            worker: resolved.is_task(),
        },
    }
}

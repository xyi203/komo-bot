//! 写代码的 worker 在哪里干活（`docs/lean.md` §7.5）：核对 `--cwd`、建 `--worktree`、开工前交代的规矩，
//! 以及 `komo worker status` 里从 git 现算的改动。
//!
//! 工作区的起点提交记在仓库的 `branch.<分支>.komo-base` 里：不另存一份，删分支时 git 会一起清掉。

use std::path::{Path, PathBuf};

use komo_kernel::durable::ConversationId;
use komo_kernel::protocol::http::ErrorCode;
use komo_tools::tools::paths::real_root;

use crate::base::Base;
use crate::chat::agent_env;
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};

/// 改动清单最多列这么多个文件。
const MAX_FILES: usize = 20;
/// 工作区所在的目录名（`{data_dir}/worktrees`）。
const WORKTREES: &str = "worktrees";

/// worker 自己的 git 工作区。
pub(crate) struct Worktree {
    pub(crate) path: PathBuf,
    pub(crate) branch: String,
}

/// `path` 是 `--worktree` 建的工作区时，它的分支名；`--cwd` 指的普通目录是 `None`。
pub(crate) fn branch_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let ours = path.parent()?.file_name()? == WORKTREES && name.starts_with("w-");
    ours.then(|| format!("komo/{name}"))
}

/// 在 `dir` 里跑一条只看结果的 git 命令；退出码非 0 时 `Err` 带 stderr。
async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await
        .map_err(|error| format!("跑不了 git：{error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// worker 的起始目录：给了 `--cwd` 就是它，否则是派它的会话的工作目录。沙箱受限的 bot 不能借
/// `--cwd` 换掉自己的可写根，只能指到自己工作目录里面。
pub(crate) async fn start_dir(
    base: &Base,
    core: &DurableCore,
    conversation: ConversationId,
    cwd: Option<&str>,
) -> OperationResult<PathBuf> {
    let config = base.snapshot();
    let caller = agent_env::resolve(base, &*core.storage, conversation, &config)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    let Some(cwd) = cwd else {
        return Ok(caller.workspace);
    };
    let dir = PathBuf::from(cwd);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(OperationError::invalid(format!(
            "--cwd 要是一个存在的目录：{cwd}。仓库还没拉下来就先 git clone"
        )));
    }
    let dir = real_root(&dir);
    if !caller.profile.sandbox.is_full() && !dir.starts_with(&caller.workspace) {
        return Err(OperationError::new(
            ErrorCode::Denied,
            format!(
                "这个 bot 的命令沙箱受限，--cwd 只能指到 {} 里面",
                caller.workspace.display()
            ),
        ));
    }
    Ok(dir)
}

/// `--worktree`：给 `dir` 所在的 git 仓库开一个独立工作区，分支 `komo/<名>`。
/// 名字取请求键的摘要，重发同一条命令得到同一个目录（已经建好就沿用，不再 `git worktree add`）。
/// worker 会话删除时不自动清理：目录与分支留给用户处理。
pub(crate) async fn create_worktree(
    base: &Base,
    dir: &Path,
    key: &str,
) -> OperationResult<Worktree> {
    if git(dir, &["rev-parse", "--show-toplevel"]).await.is_err() {
        return Err(OperationError::invalid(format!(
            "--worktree 要求 worker 的工作目录是 git 仓库：{} 不是。用 --cwd 指到仓库，或者去掉 --worktree",
            dir.display()
        )));
    }
    let digest = komo_kernel::types::digest::ContentHash::of_str(key).to_string();
    let hex: String = digest
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    let name = format!("w-{hex}");
    let path = base
        .snapshot()
        .start_only
        .data_dir
        .join(WORKTREES)
        .join(&name);
    let branch = format!("komo/{name}");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                OperationError::invalid(format!("建不了 {}：{error}", parent.display()))
            })?;
        }
        let failed =
            |error: String| OperationError::invalid(format!("git worktree add 失败：{error}"));
        let start = git(dir, &["rev-parse", "HEAD"]).await.map_err(failed)?;
        let target = path.to_string_lossy();
        git(dir, &["worktree", "add", "-b", &branch, &target, &start])
            .await
            .map_err(failed)?;
        let base_key = format!("branch.{branch}.komo-base");
        if let Err(error) = git(dir, &["config", &base_key, &start]).await {
            tracing::warn!(%error, %branch, "工作区的起点没记下，查进度时看不到改动统计");
        }
    }
    Ok(Worktree { path, branch })
}

/// 接在任务说明后面的工作区交代：在哪、能动什么、交回时写什么。
pub(crate) fn brief(dir: &Path, worktree: Option<&Worktree>) -> String {
    let place = match worktree {
        Some(worktree) => format!(
            "你在自己的 git 工作区 {} 里干活，分支 {}，别人不会动它。改动提交到这个分支。",
            worktree.path.display(),
            worktree.branch
        ),
        None => format!(
            "你在 {} 里干活，这个目录不是你独占的：别切分支，别动已有的未提交改动，任务没让提交就不提交。",
            dir.display()
        ),
    };
    format!(
        "【工作区】{place}\n\
         先看项目规范和相关代码再动手；改完跑项目自己的检查，没过就接着修。\
         任务没让推送、开 PR 或合并，就不要做。\n\
         交回时写清：改了什么、跑了哪些检查和结果、哪些没验证。"
    )
}

/// 独立工作区相对起点的改动（提交了的和没提交的一起算），给 `komo worker status` 用。
/// 不是 worker 的工作区、起点没记下或工作区已经清掉时是 `None`。
pub(crate) async fn changes(path: &Path) -> Option<String> {
    let branch = branch_of(path)?;
    let start = git(path, &["config", &format!("branch.{branch}.komo-base")])
        .await
        .ok()?;
    let range = format!("{start}..HEAD");
    let commits = git(path, &["rev-list", "--count", &range]).await.ok()?;
    let tracked = git(path, &["diff", "--numstat", &start]).await.ok()?;
    let status = git(path, &["status", "--porcelain", "--untracked-files=all"])
        .await
        .ok()?;
    let untracked = status.lines().filter_map(|line| line.strip_prefix("?? "));

    let (mut added, mut deleted) = (0u64, 0u64);
    let mut files = Vec::new();
    for line in tracked.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(plus), Some(minus), Some(file)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // 二进制文件的两格是 `-`。
        added += plus.parse::<u64>().unwrap_or(0);
        deleted += minus.parse::<u64>().unwrap_or(0);
        files.push(format!("  +{plus} -{minus} {file}"));
    }
    files.extend(untracked.map(|file| format!("  新文件 {file}")));

    let mut text = format!("工作区 {}，分支 {branch}：", path.display());
    if files.is_empty() {
        text.push_str("还没有改动");
        return Some(text);
    }
    text.push_str(&format!(
        "{commits} 个提交，{} 个文件 +{added} -{deleted}",
        files.len()
    ));
    let dirty = status.lines().count();
    if dirty > 0 {
        text.push_str(&format!("，{dirty} 个文件没提交"));
    }
    let more = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    text.push('\n');
    text.push_str(&files.join("\n"));
    if more > 0 {
        text.push_str(&format!("\n  还有 {more} 个文件"));
    }
    text.push_str(&format!(
        "\n看完整改动：git -C {} diff {}",
        path.display(),
        &start[..start.len().min(12)]
    ));
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::sessions::NewSession;
    use crate::test_support::{DEFAULT_BOT_ID, write_bot};
    use crate::worker::tests::test_app;

    async fn dir_for(home: &Path, cwd: Option<&Path>) -> OperationResult<PathBuf> {
        let app = test_app(home).await;
        let core = app.core().unwrap();
        let session = core.create_session(NewSession::new("assistant")).await;
        let conversation = session.unwrap().current_branch;
        let cwd = cwd.map(|cwd| cwd.to_string_lossy().into_owned());
        start_dir(&app.workers().base, core, conversation, cwd.as_deref()).await
    }

    #[tokio::test]
    async fn cwd_must_be_an_existing_absolute_directory() {
        let outside = tempfile::tempdir().unwrap();
        let dir = dir_for(tempfile::tempdir().unwrap().path(), Some(outside.path())).await;
        assert_eq!(dir.unwrap(), real_root(outside.path()));
        for bad in ["relative/dir", "/no/such/dir"] {
            let home = tempfile::tempdir().unwrap();
            let error = dir_for(home.path(), Some(Path::new(bad))).await;
            assert!(error.unwrap_err().0.message.contains("--cwd"));
        }
    }

    /// 沙箱受限的 bot 不能借 `--cwd` 换掉可写根，自己工作目录里面的照常。
    #[tokio::test]
    async fn a_sandboxed_bot_cannot_send_a_worker_outside_its_workspace() {
        let sandboxed = || {
            let home = tempfile::tempdir().unwrap();
            let extra = "sandbox = \"workspace-write\"\n";
            write_bot(
                home.path(),
                "assistant",
                DEFAULT_BOT_ID,
                "assistant",
                "main",
                extra,
            );
            home
        };
        let outside = tempfile::tempdir().unwrap();
        let error = dir_for(sandboxed().path(), Some(outside.path())).await;
        assert!(error.unwrap_err().0.message.contains("沙箱受限"));

        let home = sandboxed();
        let own = home.path().join("workspaces/repo");
        std::fs::create_dir_all(&own).unwrap();
        let dir = dir_for(home.path(), Some(&own)).await.unwrap();
        assert_eq!(dir, real_root(&own));
    }

    /// 不是 git 仓库时说清怎么办；同一个请求键重来得到同一个工作区；普通目录不算工作区。
    #[tokio::test]
    async fn a_worktree_is_reused_for_the_same_request_and_needs_a_repository() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let app = test_app(home.path()).await;
        let base = &app.workers().base;

        let error = create_worktree(base, repo.path(), "k").await.err().unwrap();
        assert!(error.0.message.contains("--cwd"), "{error:?}");

        git(repo.path(), &["init", "-q"]).await.unwrap();
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "初始",
            "--allow-empty",
        ];
        git(repo.path(), &commit).await.unwrap();
        let first = create_worktree(base, repo.path(), "k").await.unwrap();
        let again = create_worktree(base, repo.path(), "k").await.unwrap();
        assert_eq!(first.path, again.path);
        assert_eq!(branch_of(&first.path), Some(first.branch.clone()));
        let text = changes(&first.path).await.unwrap();
        assert!(text.ends_with("还没有改动"), "{text}");

        assert_eq!(branch_of(repo.path()), None);
        assert_eq!(changes(repo.path()).await, None);
    }
}

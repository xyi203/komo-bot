//! 写代码的 worker 在哪里干活（`docs/lean.md` §7.5、`docs/sandbox.md` §3）：核对 `--cwd`、给它一份代码副本、开工前
//! 交代的规矩、把它提交的取回原仓库，以及 `komo worker status` 里从 git 现算的改动。
//!
//! 副本从哪来、起点是哪个提交，记在 [`Source`] 里。副本归任务随便写，里面的 git 一律经 [`Copy::git`] 跑。

use std::path::{Path, PathBuf};
use std::process::Stdio;

use komo_kernel::durable::ConversationId;
use komo_kernel::protocol::http::ErrorCode;
use komo_tools::jail::{self, Jail, Source, WORKTREES};
use komo_tools::tools::paths::real_root;

use crate::base::Base;
use crate::chat::agent_env;
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};

/// 改动清单最多列这么多个文件。
const MAX_FILES: usize = 20;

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

/// 在 `dir` 里跑一条只看结果的 git 命令；退出码非 0 时 `Err` 带 stderr。不能用在任务的副本里。
async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = tokio::process::Command::new("git");
    command.arg("-C").arg(dir).args(args);
    output(command).await
}

async fn output(mut command: tokio::process::Command) -> Result<String, String> {
    let output = command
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

/// 一份任务的代码副本。
struct Copy<'a> {
    root: &'a Path,
    jail: Option<Jail>,
}

impl<'a> Copy<'a> {
    fn open(base: &Base, root: &'a Path) -> Result<Self, String> {
        let jail = base.config.jails().for_dir(root)?;
        Ok(Self { root, jail })
    }

    /// 副本里的 git：有沙箱就在沙箱里跑，那里的配置和过滤器都是任务能改的。
    fn command(&self, args: &[&str]) -> tokio::process::Command {
        match &self.jail {
            Some(jail) => {
                let mut command = jail.command(self.root, "git", &[], &[]);
                command.args(args);
                command
            }
            None => {
                let mut command = tokio::process::Command::new("git");
                command.arg("-C").arg(self.root).args(args);
                command
            }
        }
    }

    async fn git(&self, args: &[&str]) -> Result<String, String> {
        output(self.command(args)).await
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
    if jail::root_of(&config.start_only.data_dir, &dir).is_some() {
        return Err(OperationError::invalid(format!(
            "{cwd} 是另一个 worker 的工作区：要接着改就 komo worker send 给它，要新派就指到原来的仓库"
        )));
    }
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

/// 给 `dir` 所在的 git 仓库复制一份给 worker，分支 `komo/<名>`，从当前提交开始。对象库借原仓库的，不重复占盘。
/// 名字取请求键的摘要，重发同一条命令得到同一个目录。worker 会话删除时不自动清理：目录与分支留给用户处理。
pub(crate) async fn create_worktree(
    base: &Base,
    dir: &Path,
    key: &str,
) -> OperationResult<Worktree> {
    let Ok(top) = git(dir, &["rev-parse", "--show-toplevel"]).await else {
        return Err(OperationError::invalid(format!(
            "worker 要在一个 git 仓库里改代码：{} 不是。用 --cwd 指到仓库；不改代码就去掉 --cwd 和 --worktree",
            dir.display()
        )));
    };
    let digest = komo_kernel::types::digest::ContentHash::of_str(key).to_string();
    let digest = digest.rsplit(':').next().unwrap_or_default();
    let name = format!("w-{}", &digest[..digest.len().min(8)]);
    let path = real_root(&base.snapshot().start_only.data_dir)
        .join(WORKTREES)
        .join(&name);
    let branch = format!("komo/{name}");
    if !path.exists() {
        clone(Path::new(&top), &path, &branch)
            .await
            .map_err(|error| OperationError::invalid(format!("复制仓库失败：{error}")))?;
    }
    Ok(Worktree { path, branch })
}

async fn clone(top: &Path, path: &Path, branch: &str) -> Result<(), String> {
    let start = git(top, &["rev-parse", "HEAD"]).await?;
    let common = git(top, &["rev-parse", "--git-common-dir"]).await?;
    let objects = real_root(&top.join(common).join("objects"));
    // 原仓库自己也在借别人的对象时不再套一层，复制全的。
    let shared = !objects.join("info/alternates").exists();
    // 起点用分支占住：原仓库之后改写历史、清理对象，也不会清掉副本还在借的。
    git(top, &["branch", "--force", branch, &start]).await?;
    let source = Source {
        repo: top.to_path_buf(),
        objects: shared.then_some(objects),
        start: start.clone(),
    };
    source.save(path).map_err(|error| error.to_string())?;

    // 复制完再改名，半途断掉的下次重来。
    let temp = path.with_extension("new");
    let _ = std::fs::remove_dir_all(&temp);
    let into = temp.to_string_lossy();
    let how = if shared { "--shared" } else { "--no-hardlinks" };
    let from = top.to_string_lossy();
    git(
        top,
        &[
            "clone",
            "-q",
            "--no-tags",
            "--no-checkout",
            how,
            &from,
            &into,
        ],
    )
    .await?;
    git(&temp, &["checkout", "-q", "-B", branch, &start]).await?;
    let origin = git(top, &["config", "remote.origin.url"]).await;
    match origin.ok().as_deref().map(without_credentials) {
        Some(url) => git(&temp, &["remote", "set-url", "origin", &url]).await?,
        None => git(&temp, &["remote", "remove", "origin"]).await?,
    };
    for (key, fallback) in [("user.name", "Komo"), ("user.email", "komo@localhost")] {
        let value = git(top, &["config", key]).await;
        git(
            &temp,
            &["config", key, value.as_deref().unwrap_or(fallback)],
        )
        .await?;
    }
    std::fs::rename(&temp, path).map_err(|error| error.to_string())
}

/// `https://用户:令牌@主机/…` 里的登录信息不带进沙箱。
fn without_credentials(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) if scheme.starts_with("http") => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or(host);
            format!("{scheme}://{host}/{path}")
        }
        _ => url.to_owned(),
    }
}

/// 把任务在它的分支上提交的取回原仓库的同名分支。没有新提交就什么都不做。
///
/// 副本里只跑"打包"，在沙箱里；取的一方在原仓库里读那个包，用的是原仓库自己的配置。
pub(crate) async fn deliver(base: &Base, path: &Path) -> Result<(), String> {
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let (Some(branch), Some(source)) = (branch_of(path), Source::of(path)) else {
        return Ok(());
    };
    let _turn = ONE_AT_A_TIME.lock().await;
    let copy = Copy::open(base, path)?;
    let reference = format!("refs/heads/{branch}");
    let tip = copy.git(&["rev-parse", "--verify", &reference]).await?;
    let have = git(&source.repo, &["rev-parse", "--verify", "-q", &reference]).await;
    if have.is_ok_and(|have| have == tip) || tip == source.start {
        return Ok(());
    }
    let bundle = jail::state_dir(path).join("deliver.bundle");
    let file = std::fs::File::create(&bundle).map_err(|error| error.to_string())?;
    let not_start = format!("^{}", source.start);
    let mut pack = copy.command(&["bundle", "create", "-q", "-", &reference, &not_start]);
    pack.stdout(Stdio::from(file)).stderr(Stdio::piped());
    let packed = output_to_file(pack).await;
    let from = bundle.to_string_lossy();
    let refspec = format!("+{reference}:{reference}");
    let fetch = [
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "fetch",
        "-q",
        "--no-tags",
        "--no-write-fetch-head",
        &from,
        &refspec,
    ];
    let fetched = match packed {
        Ok(()) => git(&source.repo, &fetch).await.map(drop),
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_file(&bundle);
    fetched
}

async fn output_to_file(mut command: tokio::process::Command) -> Result<(), String> {
    let child = command
        .spawn()
        .map_err(|error| format!("跑不了 git：{error}"))?;
    let output = child
        .wait_with_output()
        .await
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}

/// 收尾时顺手取一次；没取成只记日志，`komo worker status` 会再取并说出原因。
pub(crate) async fn deliver_quietly(base: &Base, path: &Path) {
    if let Err(error) = deliver(base, path).await {
        tracing::warn!(%error, path = %path.display(), "任务的提交没取回原仓库");
    }
}

/// 接在任务说明后面的工作区交代：在哪、能动什么、交回时写什么。
/// `secrets` 是准它用的密钥，每个一行「名字：说明」。
pub(crate) fn brief(
    dir: &Path,
    worktree: Option<&Worktree>,
    sandboxed: bool,
    secrets: &[String],
) -> String {
    let place = match worktree {
        Some(worktree) => format!(
            "你在自己的 git 工作区 {} 里干活，分支 {}，别人不会动它。改动提交到这个分支，不要改分支名：\
             只有提交在它上面的会交回原来的仓库。",
            worktree.path.display(),
            worktree.branch
        ),
        None => format!(
            "你在 {} 里干活，这个目录不是你独占的：别切分支，别动已有的未提交改动，任务没让提交就不提交。",
            dir.display()
        ),
    };
    let login = if secrets.is_empty() {
        "没有任何登录信息，推不了代码"
    } else {
        "除了下面列的密钥没有别的登录信息"
    };
    let sandbox = if sandboxed {
        format!(
            "你在沙箱里：只写得了工作区、家目录和 /tmp；{login}；只连得上代码托管和装依赖的\
             网站，走 HTTPS；用不了 komo 命令和外部服务。碰到做不了的别绕，写清缺什么，用「状态：受阻」交回。\n"
        )
    } else {
        String::new()
    };
    let secrets = if secrets.is_empty() {
        String::new()
    } else {
        format!(
            "准你用的密钥（bash 的 secrets 里写名字，值在同名环境变量里，别打印、别写进文件或提交）：\n{}\n",
            secrets.join("\n")
        )
    };
    format!(
        "【工作区】{place}\n{sandbox}{secrets}\
         先看项目规范和相关代码再动手；改完跑项目自己的检查，没过就接着修。\
         任务没让推送、开 PR 或合并，就不要做。\n\
         交回时写清：改了什么、跑了哪些检查和结果、哪些没验证。"
    )
}

/// 独立工作区相对起点的改动（提交了的和没提交的一起算），给 `komo worker status` 用；顺手把新提交取回原仓库。
/// 不是 worker 的工作区或工作区已经清掉时是 `None`。
pub(crate) async fn changes(base: &Base, path: &Path) -> Option<String> {
    let branch = branch_of(path)?;
    let source = Source::of(path).filter(|_| path.is_dir())?;
    let delivered = deliver(base, path).await;
    let copy = match Copy::open(base, path) {
        Ok(copy) => copy,
        Err(error) => return Some(format!("看不了工作区 {}：{error}", path.display())),
    };
    let start = source.start;
    let range = format!("{start}..HEAD");
    let commits = copy.git(&["rev-list", "--count", &range]).await.ok()?;
    let tracked = copy.git(&["diff", "--numstat", &start]).await.ok()?;
    let status = ["status", "--porcelain", "--untracked-files=all"];
    let status = copy.git(&status).await.ok()?;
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
    match delivered {
        Err(error) => text.push_str(&format!("\n提交没取回原仓库：{error}")),
        Ok(()) if commits != "0" => text.push_str(&format!(
            "\n提交已取回原仓库。看完整改动：git -C {} diff {} {branch}",
            source.repo.display(),
            &start[..start.len().min(12)]
        )),
        Ok(()) => {}
    }
    if dirty > 0 {
        text.push_str("\n没提交的不会交回：要就 komo worker send 让它提交");
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::sessions::NewSession;
    use crate::test_support::{DEFAULT_BOT_ID, write_bot};
    use crate::worker::tests::{test_app, test_app_with};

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

    #[test]
    fn login_details_in_the_remote_address_are_not_copied() {
        for (url, clean) in [
            (
                "https://u:token@github.com/a/b.git",
                "https://github.com/a/b.git",
            ),
            ("https://github.com/a/b", "https://github.com/a/b"),
            ("git@github.com:a/b.git", "git@github.com:a/b.git"),
        ] {
            assert_eq!(without_credentials(url), clean);
        }
    }

    /// 不是 git 仓库时说清怎么办；同一个请求键重来得到同一个工作区；普通目录不算工作区。
    #[tokio::test]
    async fn a_worktree_is_reused_for_the_same_request_and_needs_a_repository() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let extra = "[execution]\ntask_sandbox = false\n";
        let app = test_app_with(home.path(), extra).await;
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
        let text = changes(base, &first.path).await.unwrap();
        assert!(text.ends_with("还没有改动"), "{text}");

        // 别的 worker 的工作区不能当 `--cwd` 再派。
        let core = app.core().unwrap();
        let session = core.create_session(NewSession::new("assistant")).await;
        let conversation = session.unwrap().current_branch;
        let other = first.path.to_str();
        let error = start_dir(base, core, conversation, other).await;
        assert!(error.unwrap_err().0.message.contains("另一个 worker"));

        assert_eq!(branch_of(repo.path()), None);
        assert_eq!(changes(base, repo.path()).await, None);
    }
}

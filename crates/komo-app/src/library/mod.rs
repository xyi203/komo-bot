//! 资料库（`docs/library.md`）：bot 正式交付的文件和链接。
//!
//! 文件复制一份进 `{home}/library/<bot>/<版本 id>/<文件名>`，原文件之后改了、删了都不影响它；记录在 `aux.db`。
//! 归哪个 bot 由调用的会话决定，worker 算派它的那个。

mod media;

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::protocol::http::ErrorCode;
use komo_kernel::protocol::library::{LibraryFileView, LibraryItem, LibraryResponse};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{SessionId, uuid_v7_at};
use komo_store::db::from_ts;
use komo_store::{DeliveryOutcome, LibraryFile, NewDelivery, StoredLibraryItem, TursoLibraryRepo};
use komo_tools::tools::paths::open_real;

use crate::base::Base;
use crate::chat::agent_env;
use crate::error::{OperationError, OperationResult};

pub use media::content_type;

pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TITLE_CHARS: usize = 200;

/// 资料库在数据目录里的位置。
pub fn dir(home: &Path) -> PathBuf {
    home.join("library")
}

/// 交付的是什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// 解析过的真实路径。
    File(PathBuf),
    Link(String),
}

/// 查到的一条。
pub struct Found {
    pub item: LibraryItem,
    pub path: Option<PathBuf>,
    /// 是查的那个 bot 自己的。
    pub own: bool,
}

pub struct Library {
    base: Arc<Base>,
    repo: TursoLibraryRepo,
    /// 同一样东西同时放两次时排队，不会变成两条。
    delivering: tokio::sync::Mutex<()>,
}

impl Library {
    pub fn new(base: Arc<Base>) -> Self {
        let repo = TursoLibraryRepo::new(base.db.clone());
        Self {
            base,
            repo,
            delivering: tokio::sync::Mutex::new(()),
        }
    }

    async fn caller(&self, session: &SessionId) -> OperationResult<(String, MemoryMode)> {
        let core = self.base.core()?;
        let record = core.session(session.as_str()).await?;
        let snapshot = self.base.snapshot();
        let resolved =
            agent_env::resolve(&self.base, &*core.storage, record.current_branch, &snapshot).await;
        let resolved = resolved.map_err(internal)?;
        Ok((resolved.agent_id, resolved.profile.memory))
    }

    /// 放进调用会话那个 bot 的资料库。同一个文件或网址再放一次是更新原来那条。
    pub async fn deliver(
        &self,
        session: &SessionId,
        source: Source,
        title: Option<String>,
        item: Option<String>,
    ) -> OperationResult<(LibraryItem, DeliveryOutcome)> {
        let (bot, _) = self.caller(session).await?;
        let title = title.as_deref().and_then(one_line);
        let now = self.base.clock.now();
        let _one = self.delivering.lock().await;
        let (source, fallback_title, stored) = match source {
            Source::Link(url) => {
                let parsed = reqwest::Url::parse(url.trim())
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .ok_or_else(|| OperationError::invalid("url 要写完整的 http(s) 网址"))?;
                (parsed.to_string(), parsed.to_string(), None)
            }
            Source::File(path) => {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| OperationError::invalid("文件名不是 UTF-8，先改个名"))?
                    .to_owned();
                let id = uuid_v7_at(now).to_string();
                let dir = dir(&self.base.home).join(&bot).join(&id);
                let (from, into, file_name) = (path.clone(), dir.clone(), name.clone());
                let (size, digest) =
                    tokio::task::spawn_blocking(move || copy_in(&from, &into, &file_name))
                        .await
                        .map_err(internal)??;
                let file = LibraryFile {
                    id,
                    name: name.clone(),
                    size,
                    digest,
                };
                (path.display().to_string(), name, Some((file, dir)))
            }
        };
        let (file, dir) = stored.unzip();
        let delivered = self
            .repo
            .deliver(
                NewDelivery {
                    bot,
                    item,
                    source,
                    title,
                    fallback_title,
                    session: session.to_string(),
                    file: file.clone(),
                },
                now,
            )
            .await;
        // 没有记成新的一版，刚复制进来的那份就没人指着。
        let kept = delivered
            .as_ref()
            .is_ok_and(|(stored, _)| stored.file == file);
        if let Some(dir) = dir.filter(|_| !kept)
            && let Err(error) = tokio::fs::remove_dir_all(&dir).await
        {
            tracing::warn!(%error, dir = %dir.display(), "没用上的资料库文件没删掉");
        }
        let (stored, outcome) = delivered?;
        Ok((view(&self.base.snapshot(), stored), outcome))
    }

    /// 调用会话那个 bot 查得到的条目，自己的在前：标题、文件名、网址或别的 bot 的名字里有 `query` 的。
    /// 带上文件在磁盘上的位置，给 `read` 用。给别人用的 bot（`memory = private / off`）只查得到自己的。
    pub async fn search(
        &self,
        session: &SessionId,
        query: Option<&str>,
    ) -> OperationResult<Vec<Found>> {
        let (bot, memory) = self.caller(session).await?;
        let wanted = query.unwrap_or_default().trim().to_lowercase();
        let snapshot = self.base.snapshot();
        let only = (memory != MemoryMode::Shared).then_some(bot.as_str());
        let (own, others): (Vec<_>, Vec<_>) = self
            .repo
            .list(only)
            .await?
            .into_iter()
            .partition(|stored| stored.bot == bot);
        Ok(own
            .into_iter()
            .chain(others)
            .map(|stored| {
                let path = self.path_of(&stored);
                let own = stored.bot == bot;
                Found {
                    item: view(&snapshot, stored),
                    path,
                    own,
                }
            })
            .filter(|Found { item, own, .. }| {
                let name = item.file.as_ref().map(|file| &file.name);
                let owner = item.bot_name.as_ref().filter(|_| !own);
                [Some(&item.title), name, item.url.as_ref(), owner]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&wanted))
            })
            .collect())
    }

    /// 给用户看的清单：一个 bot 的，或全部（含已删除的 bot 留下的）。
    pub async fn list(&self, bot: Option<&str>) -> OperationResult<LibraryResponse> {
        let snapshot = self.base.snapshot();
        let items = self.repo.list(bot).await?;
        Ok(LibraryResponse {
            items: items
                .into_iter()
                .map(|stored| view(&snapshot, stored))
                .collect(),
        })
    }

    pub async fn star(&self, id: &str, starred: bool) -> OperationResult<LibraryItem> {
        self.repo.star(id, starred).await?;
        Ok(view(&self.base.snapshot(), self.repo.get(id).await?))
    }

    /// 最新一版的文件名和它在磁盘上的位置。
    pub async fn file(&self, id: &str) -> OperationResult<(String, PathBuf)> {
        let stored = self.repo.get(id).await?;
        let path = self.path_of(&stored);
        stored
            .file
            .map(|file| file.name)
            .zip(path)
            .ok_or_else(|| OperationError::invalid("这一条是链接，没有文件"))
    }

    fn path_of(&self, stored: &StoredLibraryItem) -> Option<PathBuf> {
        let file = stored.file.as_ref()?;
        Some(
            dir(&self.base.home)
                .join(&stored.bot)
                .join(&file.id)
                .join(&file.name),
        )
    }
}

fn internal(error: impl std::fmt::Display) -> OperationError {
    OperationError::new(ErrorCode::Internal, error.to_string())
}

fn one_line(title: &str) -> Option<String> {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| line.chars().take(MAX_TITLE_CHARS).collect())
}

/// 复制进新目录，给出大小和内容哈希。
fn copy_in(from: &Path, into: &Path, name: &str) -> OperationResult<(i64, String)> {
    let unreadable = |error: std::io::Error| {
        OperationError::invalid(format!("读不了 {}：{error}", from.display()))
    };
    // 先看类型再打开：打开一个没人写的管道会一直等。
    if !std::fs::metadata(from).map_err(unreadable)?.is_file() {
        return Err(OperationError::invalid(format!(
            "{} 不是文件；一次放一个文件，目录先打包",
            from.display()
        )));
    }
    let mut bytes = Vec::new();
    open_real(from)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(OperationError::invalid(format!(
            "文件超过 {} MB，资料库不收",
            MAX_FILE_BYTES / 1024 / 1024
        )));
    }
    let saved =
        std::fs::create_dir_all(into).and_then(|()| std::fs::write(into.join(name), &bytes));
    if let Err(error) = saved {
        let _ = std::fs::remove_dir_all(into);
        return Err(internal(format!("存不进资料库：{error}")));
    }
    Ok((
        bytes.len() as i64,
        ContentHash::of_bytes(&bytes).as_str().to_owned(),
    ))
}

fn view(snapshot: &ConfigSnapshot, stored: StoredLibraryItem) -> LibraryItem {
    let file = stored.file.map(|file| LibraryFileView {
        preview: media::preview(&file.name),
        size: file.size.max(0) as u64,
        name: file.name,
    });
    LibraryItem {
        bot_name: snapshot
            .agent
            .get(&stored.bot)
            .map(|profile| snapshot.agent.display_name(profile).to_owned()),
        url: file.is_none().then_some(stored.source),
        id: stored.id,
        bot: stored.bot,
        title: stored.title,
        file,
        version: u32::try_from(stored.version).unwrap_or(1),
        starred: stored.starred,
        session: SessionId::from_raw(stored.session),
        created_at: from_ts(stored.created_at),
        updated_at: from_ts(stored.updated_at),
    }
}

#[cfg(test)]
mod tests;

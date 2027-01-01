//! bot 的文档（`docs/memory-redesign.md` §4）：`SOUL.md`、`MEMORY.md`、`memory/archive.md`、`memory/<主题>.md`
//! 存在 `aux.db`（`bot_documents` + 每一版的 `bot_document_revisions`），**库里的为准**；
//! `{bot_dir}`（`<数据目录>/bots/<slug>`）下的同名文件是投影，给 worker、`cat` 与下载看，直接改不会生效。
//!
//! 写入只走这里（`tools.memory` / `memory.write`、网页、Tidy-up）：读改写过同一把进程内的锁，
//! 一次保存是一个事务、每份文档带期望 revision；存完更新缓存、再写投影。读走缓存，同步、不碰库，
//! 所以装配提示（同步的 `sections::build`）照旧能读。
//!
//! `memory/journal/YYYY-MM.md` 不是文档，照旧是 komo 追加的文件（结案时记一行）。
//!
//! 旧版直接改文件、靠 `memory/.seen` 把悄悄删掉的行放回；文档进库之后没人能绕开这里改，那一套删了。
//! 启动时 [`BotDocs::import_legacy`] 把还没进库的 bot 的旧文件导成第一版（原样另存一份在 `.pre-db-<日期>/`）。
//!
//! 共享记忆（「关于用户」，§3）是同一套：作用域 `shared`、bot 为空，只有 `MEMORY.md` 与它的 archive，
//! 投影在 `<数据目录>/shared/`。[`BotFiles::shared`] 拿到它，读写的方法与 bot 的一样。
//!
//! `MEMORY.md` 的行操作（加、换、忘）都走 [`BotFiles::apply_lines`]：一次调用多行全成或全不成，
//! 结果超上限（bot 4 KB、共享 2 KB）且比原来大就拒绝，`· until: YYYY-MM-DD` 过了的行由 [`BotFiles::expire`] 移进 archive。

pub mod own;
pub mod tidy;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use jiff::Timestamp;
use jiff::civil::Date;
use komo_kernel::traits::{BotDocRepo, RepoError};
use komo_kernel::types::bot_doc::{BotDoc, DocAuthor, DocChange, DocKey, DocScope, DocWrite};

pub const SOUL: &str = "SOUL.md";
pub const MEMORY: &str = "MEMORY.md";
pub const ARCHIVE: &str = "memory/archive.md";

/// `MEMORY.md` 的上限（字节，§3）：bot 的 4 KB、共享的 2 KB。超了拒绝新增，删与缩短照样能做。
pub const MEMORY_LIMIT: usize = 4096;
pub const SHARED_MEMORY_LIMIT: usize = 2048;

/// 行内的到期标记：`· until: YYYY-MM-DD`。
pub(crate) const UNTIL_MARKER: &str = "· until:";

/// 共享记忆的投影目录。
pub fn shared_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("shared")
}

/// 投影文件的第一行：`cat` 的人和模型一眼知道改它没用。
pub const PROJECTION_HEADER: &str =
    "<!-- komo 生成：直接改这个文件不会生效，用 tools.memory 改 -->";

/// 认投影说明行只看开头：说明的措辞改过，旧文件里的那一行也要认得。
pub const PROJECTION_MARK: &str = "<!-- komo 生成";

/// 这个 bot 的 `{bot_dir}`（`bots/<dir_name>`）。
pub fn bot_dir(data_dir: &Path, dir_name: &str) -> PathBuf {
    data_dir.join("bots").join(dir_name)
}

/// 按 bot UUID 从当前快照找到它的 `{bot_dir}`（按目录 slug，改名不搬目录）。
pub fn bot_dir_of(config: &komo_kernel::protocol::config::ConfigSnapshot, bot_id: &str) -> PathBuf {
    let dir_name = config
        .agent
        .get(bot_id)
        .filter(|profile| !profile.dir_name.is_empty())
        .map(|profile| profile.dir_name.as_str())
        .unwrap_or(bot_id);
    bot_dir(&config.start_only.data_dir, dir_name)
}

/// 一行是不是"一件事"：非空、不是标题。标题和空行只是排版，Tidy-up 不管它们。
pub(crate) fn is_item(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DocError {
    #[error("要写什么：内容是空的")]
    Empty,
    #[error("{}", not_found_text(.0, .1))]
    NotFound(String, Vec<String>),
    /// 宽松匹配（不带日期等）对上了不止一行：哪一行都不动，列出候选。
    #[error("{}", ambiguous_text(.0, .1))]
    Ambiguous(String, Vec<String>),
    #[error("{0}")]
    Invalid(String),
    #[error("它刚被改过：重新读一遍再改")]
    Conflict,
    #[error("{0}")]
    Io(String),
}

fn not_found_text(dir: &str, near: &[String]) -> String {
    let mut text = format!(
        "MEMORY.md 里没有这一行（开头的「- 日期 」可以不写，其余要一字不差）：先 read（或 cat {dir}/MEMORY.md）复制原文"
    );
    if !near.is_empty() {
        text.push_str("。最像的几行：");
        for line in near {
            text.push_str(&format!("\n{line}"));
        }
    }
    text
}

fn ambiguous_text(wanted: &str, candidates: &[String]) -> String {
    let mut text = format!(
        "MEMORY.md 里有 {} 行都对得上「{wanted}」，没有改：写出完整的一行（带「- 日期 」）再试。候选：",
        candidates.len()
    );
    for line in candidates {
        text.push_str(&format!("\n{line}"));
    }
    text
}

impl From<RepoError> for DocError {
    fn from(error: RepoError) -> Self {
        match error {
            RepoError::VersionConflict { .. } => DocError::Conflict,
            other => DocError::Io(other.to_string()),
        }
    }
}

/// 全部 bot 文档的缓存与唯一写入口。
pub struct BotDocs {
    repo: Arc<dyn BotDocRepo>,
    cache: RwLock<BTreeMap<DocKey, BotDoc>>,
    write: tokio::sync::Mutex<()>,
}

impl BotDocs {
    pub async fn load(repo: Arc<dyn BotDocRepo>) -> Result<Self, RepoError> {
        let docs = repo.all().await?;
        Ok(BotDocs {
            repo,
            cache: RwLock::new(docs.into_iter().map(|doc| (doc.key.clone(), doc)).collect()),
            write: tokio::sync::Mutex::new(()),
        })
    }

    pub fn repo(&self) -> &Arc<dyn BotDocRepo> {
        &self.repo
    }

    fn get(&self, key: &DocKey) -> Option<BotDoc> {
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
    }

    fn docs_of(&self, owner: &Owner) -> Vec<BotDoc> {
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .filter(|doc| owner.owns(&doc.key))
            .cloned()
            .collect()
    }

    fn has_any(&self, bot: &str) -> bool {
        let owner = Owner::bot(bot);
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .any(|key| owner.owns(key))
    }

    /// 每个 bot 的 `MEMORY.md`（bot UUID → 正文），「提升到共享」比对用。
    pub fn bot_memories(&self) -> Vec<(String, String)> {
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .filter(|doc| doc.key.scope == DocScope::Bot && doc.key.path == MEMORY)
            .map(|doc| (doc.key.bot.clone(), doc.content.clone()))
            .collect()
    }

    /// 读改写一次：持锁时 `edit` 拿到这个 bot 此刻的文档（路径 → 正文），返回要写的（路径 → 新全文）；
    /// 每份带它此刻的 revision 作期望值，一个事务存完，再更新缓存、写投影。返回 `edit` 给的结果。
    async fn edit<T>(
        &self,
        owner: &Owner,
        dir: &Path,
        change: DocChange,
        now: Timestamp,
        edit: impl FnOnce(&Current) -> Result<(Vec<(String, String)>, T), DocError>,
    ) -> Result<T, DocError> {
        let _guard = self.write.lock().await;
        let current = Current {
            docs: self
                .docs_of(owner)
                .into_iter()
                .map(|doc| (doc.key.path.clone(), doc))
                .collect(),
        };
        let (changes, out) = edit(&current)?;
        if changes.is_empty() {
            return Ok(out);
        }
        let writes = changes
            .into_iter()
            .map(|(path, content)| DocWrite {
                expected: Some(current.revision(&path)),
                key: owner.key(&path),
                content,
            })
            .collect();
        let saved = self.repo.save(writes, change, now).await?;
        {
            let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
            for doc in &saved {
                cache.insert(doc.key.clone(), doc.clone());
            }
        }
        for doc in &saved {
            if let Err(error) = project(dir, doc) {
                tracing::warn!(path = %doc.key.path, %error, "文档存进库了，投影文件没写成");
            }
        }
        Ok(out)
    }

    /// 还没有任何文档进库的 bot：把 `{bot_dir}` 里的旧文件导成第一版，原样另存到 `.pre-db-<日期>/`，
    /// 删掉不再用的 `memory/.seen`，再写投影。没有旧文件就什么都不做。返回导了几份。
    pub async fn import_legacy(
        &self,
        bot: &str,
        dir: &Path,
        today: Date,
        now: Timestamp,
    ) -> Result<usize, DocError> {
        if self.has_any(bot) {
            return Ok(0);
        }
        let io = |error: std::io::Error| DocError::Io(error.to_string());
        let mut found: Vec<(String, String)> = Vec::new();
        for path in [SOUL, MEMORY, ARCHIVE] {
            if let Some(text) = read_if_exists(&dir.join(path)).map_err(io)? {
                found.push((path.to_owned(), strip_header(&text)));
            }
        }
        for (name, text) in legacy_topics(dir).map_err(io)? {
            found.push((format!("memory/{name}.md"), strip_header(&text)));
        }
        if found.is_empty() {
            return Ok(0);
        }
        let backup = dir.join(format!(".pre-db-{today}"));
        for (path, _) in &found {
            let target = backup.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(io)?;
            }
            fs::copy(dir.join(path), &target).map_err(io)?;
        }
        let count = found.len();
        let _guard = self.write.lock().await;
        let writes = found
            .into_iter()
            .map(|(path, content)| DocWrite {
                key: DocKey::bot(bot, &path),
                content,
                expected: Some(0),
            })
            .collect();
        let saved = self
            .repo
            .save(writes, DocChange::new(DocAuthor::System, "迁移"), now)
            .await?;
        {
            let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
            for doc in &saved {
                cache.insert(doc.key.clone(), doc.clone());
            }
        }
        for doc in &saved {
            project(dir, doc).map_err(io)?;
        }
        let _ = fs::remove_file(dir.join("memory").join(".seen"));
        Ok(count)
    }
}

/// 文档归谁：某个 bot，或共享（bot 为空串）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    scope: DocScope,
    bot: String,
}

impl Owner {
    fn bot(bot: &str) -> Self {
        Owner {
            scope: DocScope::Bot,
            bot: bot.to_owned(),
        }
    }

    fn shared() -> Self {
        Owner {
            scope: DocScope::Shared,
            bot: String::new(),
        }
    }

    fn key(&self, path: &str) -> DocKey {
        DocKey {
            scope: self.scope,
            bot: self.bot.clone(),
            path: path.to_owned(),
        }
    }

    fn owns(&self, key: &DocKey) -> bool {
        key.scope == self.scope && key.bot == self.bot
    }
}

/// [`BotDocs::edit`] 里这个 bot 此刻的文档。
pub(crate) struct Current {
    docs: BTreeMap<String, BotDoc>,
}

impl Current {
    fn text(&self, path: &str) -> &str {
        self.docs
            .get(path)
            .map(|doc| doc.content.as_str())
            .unwrap_or("")
    }

    fn revision(&self, path: &str) -> u32 {
        self.docs.get(path).map(|doc| doc.revision).unwrap_or(0)
    }
}

/// 一个 bot（或共享）的文档：同步读缓存，异步写。`dir` 只用来写投影与 journal。
#[derive(Clone)]
pub struct BotFiles {
    docs: Arc<BotDocs>,
    owner: Owner,
    dir: PathBuf,
}

/// `MEMORY.md` 的一个行操作（`memory.edit`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineOp {
    Add(String),
    Replace { old: String, new: String },
    Forget(String),
}

/// 一行改动（回执、撤销用）：`old` → `new`，加是没有 `old`，忘是没有 `new`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    pub old: Option<String>,
    pub new: Option<String>,
}

impl BotFiles {
    pub fn new(docs: Arc<BotDocs>, bot: &str, dir: PathBuf) -> Self {
        BotFiles {
            docs,
            owner: Owner::bot(bot),
            dir,
        }
    }

    /// 共享记忆（「关于用户」）：`dir` 是 [`shared_dir`]。
    pub fn shared(docs: Arc<BotDocs>, dir: PathBuf) -> Self {
        BotFiles {
            docs,
            owner: Owner::shared(),
            dir,
        }
    }

    pub fn is_shared(&self) -> bool {
        self.owner.scope == DocScope::Shared
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// bot UUID；共享的是空串。
    pub fn bot(&self) -> &str {
        &self.owner.bot
    }

    /// 这份 `MEMORY.md` 的字节上限。
    pub fn memory_limit(&self) -> usize {
        if self.is_shared() {
            SHARED_MEMORY_LIMIT
        } else {
            MEMORY_LIMIT
        }
    }

    pub fn key(&self, path: &str) -> DocKey {
        self.owner.key(path)
    }

    /// 全部文档此刻的样子，按路径排。
    pub fn documents(&self) -> Vec<BotDoc> {
        let mut docs = self.docs.docs_of(&self.owner);
        docs.sort_by(|a, b| a.key.path.cmp(&b.key.path));
        docs
    }

    /// 一份文档此刻的样子。
    pub fn document(&self, path: &str) -> Option<BotDoc> {
        self.docs.get(&self.key(path))
    }

    pub fn repo(&self) -> &Arc<dyn BotDocRepo> {
        self.docs.repo()
    }

    pub fn memory_path(&self) -> PathBuf {
        self.dir.join(MEMORY)
    }

    pub fn topic_path(&self, topic: &str) -> PathBuf {
        self.dir.join(topic_doc(topic))
    }

    pub fn journal_path(&self, date: Date) -> PathBuf {
        self.dir.join("memory").join("journal").join(format!(
            "{:04}-{:02}.md",
            date.year(),
            date.month()
        ))
    }

    pub fn soul_path(&self) -> PathBuf {
        self.dir.join(SOUL)
    }

    fn text(&self, path: &str) -> String {
        self.docs
            .get(&self.key(path))
            .map(|doc| doc.content)
            .unwrap_or_default()
    }

    /// 一份文档此刻的 revision；还没有 = 0。
    pub fn revision(&self, path: &str) -> u32 {
        self.docs
            .get(&self.key(path))
            .map(|doc| doc.revision)
            .unwrap_or(0)
    }

    /// `SOUL.md` 的正文；还没有就是空的。
    pub fn read_soul(&self) -> String {
        self.text(SOUL)
    }

    /// `MEMORY.md` 的正文；还没有就是空的。
    pub fn read_memory(&self) -> String {
        self.text(MEMORY)
    }

    pub fn read_archive(&self) -> String {
        self.text(ARCHIVE)
    }

    /// 主题文档（`memory/*.md`，不含 `archive.md`）：名字与正文，按名字排。
    pub fn topics(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .docs
            .docs_of(&self.owner)
            .into_iter()
            .filter_map(|doc| {
                let name = doc.key.path.strip_prefix("memory/")?.strip_suffix(".md")?;
                (doc.key.path != ARCHIVE).then(|| (name.to_owned(), doc.content.clone()))
            })
            .collect();
        out.sort();
        out
    }

    /// 一份主题文档；没有就是 `None`。
    pub fn topic(&self, name: &str) -> Option<String> {
        self.docs
            .get(&self.key(&topic_doc(name)))
            .map(|doc| doc.content)
    }

    /// 把这个 bot 的投影文件校回库里的样子（装配提示前调）：被直接改过、删掉的都写回去。返回写回了几份。
    pub fn project(&self) -> usize {
        let mut fixed = 0;
        for doc in self.docs.docs_of(&self.owner) {
            let path = self.dir.join(&doc.key.path);
            let wanted = projection(&doc.content);
            if read_if_exists(&path).ok().flatten().as_deref() == Some(wanted.as_str()) {
                continue;
            }
            match project(&self.dir, &doc) {
                Ok(()) => fixed += 1,
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "投影文件没写成")
                }
            }
        }
        fixed
    }

    /// `memory.edit`：加一行到 `MEMORY.md` 顶部（标题之后）。没写日期补上 `date`；已经有同一句只刷新日期。
    /// 返回实际写下的那一行；`None` = 已经有一模一样的了。
    pub async fn add_memory_line(
        &self,
        line: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<Option<String>, DocError> {
        let changes = self
            .apply_lines(&[LineOp::Add(line.to_owned())], date, change, now)
            .await?;
        Ok(changes.into_iter().next().and_then(|c| c.new))
    }

    /// `memory.edit`：对上的那一行移到 `memory/archive.md`（怎么算对上见 [`find_line`]）。
    /// 返回移走的那一行（`MEMORY.md` 里的原样）。
    pub async fn forget(
        &self,
        fact: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<String, DocError> {
        let changes = self
            .apply_lines(&[LineOp::Forget(fact.to_owned())], date, change, now)
            .await?;
        changes
            .into_iter()
            .find_map(|c| c.old)
            .ok_or(DocError::Empty)
    }

    /// `memory.edit`：旧行（怎么算对上见 [`find_line`]）进 `memory/archive.md`（原因 `replace`），
    /// 新行写在原位。新行没写日期补上 `date`，写了照原样。返回写下的新行。
    pub async fn replace_memory_line(
        &self,
        old: &str,
        new: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<String, DocError> {
        let changes = self
            .apply_lines(
                &[LineOp::Replace {
                    old: old.to_owned(),
                    new: new.to_owned(),
                }],
                date,
                change,
                now,
            )
            .await?;
        changes
            .into_iter()
            .find_map(|c| c.new)
            .ok_or(DocError::Empty)
    }

    /// 一次做完几个行操作（`memory.edit`）：按顺序作用在同一份 `MEMORY.md` 上，全成或全不成，
    /// 换掉、忘掉的原行进 archive。结果超过 [`Self::memory_limit`] 且比原来大就拒绝。
    /// 返回每个实际生效的改动（已经有了的加不算）。
    pub async fn apply_lines(
        &self,
        ops: &[LineOp],
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<Vec<LineChange>, DocError> {
        if ops.is_empty() {
            return Err(DocError::Empty);
        }
        let ops: Vec<LineOp> = ops
            .iter()
            .map(|op| {
                Ok(match op {
                    LineOp::Add(line) => LineOp::Add(fact_line(line, date)?),
                    LineOp::Replace { old, new } => LineOp::Replace {
                        old: single_line(old)?,
                        new: fact_line(new, date)?,
                    },
                    LineOp::Forget(old) => LineOp::Forget(single_line(old)?),
                })
            })
            .collect::<Result<_, DocError>>()?;
        let dir = self.dir.display().to_string();
        let limit = self.memory_limit();
        let shared = self.is_shared();
        self.docs
            .edit(&self.owner, &self.dir, change, now, |current| {
                let before = current.text(MEMORY);
                let mut lines: Vec<String> = before.lines().map(str::to_owned).collect();
                let mut archived = Vec::new();
                let mut changes = Vec::new();
                let mut added = 0;
                for op in &ops {
                    match op {
                        LineOp::Add(line) => {
                            if let Some(at) = lines.iter().position(|e| same_fact(e, line)) {
                                if lines[at].trim() != line {
                                    changes.push(LineChange {
                                        old: Some(lines[at].trim().to_owned()),
                                        new: Some(line.clone()),
                                    });
                                    lines[at] = line.clone();
                                }
                                continue;
                            }
                            let at = lines.iter().position(|l| is_item(l)).unwrap_or(lines.len());
                            lines.insert((at + added).min(lines.len()), line.clone());
                            added += 1;
                            changes.push(LineChange {
                                old: None,
                                new: Some(line.clone()),
                            });
                        }
                        LineOp::Replace { old, new } => {
                            let old = &find_line(&lines, old, &dir)?;
                            let at = lines
                                .iter()
                                .position(|l| l.trim() == old)
                                .expect("find_line 找到的行在");
                            let already = lines.iter().any(|l| l.trim() == new);
                            archived.push(archive_entry(date, "replace", old));
                            if already {
                                lines.remove(at);
                            } else {
                                lines[at] = new.clone();
                            }
                            lines.retain(|l| l.trim() != old);
                            changes.push(LineChange {
                                old: Some(old.clone()),
                                new: Some(new.clone()),
                            });
                        }
                        LineOp::Forget(old) => {
                            let old = &find_line(&lines, old, &dir)?;
                            lines.retain(|l| l.trim() != old);
                            archived.push(archive_entry(date, "forget", old));
                            changes.push(LineChange {
                                old: Some(old.clone()),
                                new: None,
                            });
                        }
                    }
                }
                let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                let next = join_lines(&refs);
                if next.len() > limit && next.len() > before.len() {
                    let which = if shared { "共享 MEMORY.md" } else { "MEMORY.md" };
                    return Err(DocError::Invalid(format!(
                        "{which} 会变成 {} 字节，超过上限 {limit}：先合并相近的行、用 replace 写短，\
                         或把细节下放到主题文档（write），可以在同一次 edit 的 ops 里删旧加新",
                        next.len()
                    )));
                }
                let mut writes = Vec::new();
                if !archived.is_empty() {
                    writes.push((ARCHIVE.to_owned(), append(current.text(ARCHIVE), &archived)));
                }
                if next != before {
                    writes.push((MEMORY.to_owned(), next));
                }
                Ok((writes, changes))
            })
            .await
    }

    /// 把 `· until:` 早于 `today` 的行移进 archive（原因「到期」），一次保存。返回移走的行。
    pub async fn expire(&self, today: Date, now: Timestamp) -> Result<Vec<String>, DocError> {
        let due = |line: &str| until_of(line).is_some_and(|until| until < today);
        if !self.read_memory().lines().any(due) {
            return Ok(Vec::new());
        }
        self.docs
            .edit(
                &self.owner,
                &self.dir,
                DocChange::new(DocAuthor::System, "到期"),
                now,
                |current| {
                    let memory = current.text(MEMORY);
                    let (gone, kept): (Vec<&str>, Vec<&str>) =
                        memory.lines().partition(|line| due(line));
                    if gone.is_empty() {
                        return Ok((Vec::new(), Vec::new()));
                    }
                    let entries: Vec<String> = gone
                        .iter()
                        .map(|line| archive_entry(today, "到期", line.trim()))
                        .collect();
                    Ok((
                        vec![
                            (ARCHIVE.to_owned(), append(current.text(ARCHIVE), &entries)),
                            (MEMORY.to_owned(), join_lines(&kept)),
                        ],
                        gone.iter().map(|line| line.trim().to_owned()).collect(),
                    ))
                },
            )
            .await
    }

    /// 撤销一行改动（§7）：去掉 `remove`（逐字），把 `restore` 放回它的位置（没有 `remove` 就放到标题之后）。
    /// `expected` 是看到回执时 `MEMORY.md` 的 revision：之后又改过就冲突，不猜。
    pub async fn revert_line(
        &self,
        remove: Option<&str>,
        restore: Option<&str>,
        expected: Option<u32>,
        change: DocChange,
        now: Timestamp,
    ) -> Result<(), DocError> {
        let remove = remove.map(single_line).transpose()?;
        let restore = restore.map(single_line).transpose()?;
        if remove.is_none() && restore.is_none() {
            return Err(DocError::Empty);
        }
        let dir = self.dir.display().to_string();
        self.docs
            .edit(&self.owner, &self.dir, change, now, |current| {
                if let Some(expected) = expected
                    && expected != current.revision(MEMORY)
                {
                    return Err(DocError::Conflict);
                }
                let mut lines: Vec<String> =
                    current.text(MEMORY).lines().map(str::to_owned).collect();
                let mut at = None;
                if let Some(remove) = &remove {
                    let found = lines
                        .iter()
                        .position(|l| l.trim() == remove)
                        .ok_or_else(|| DocError::NotFound(dir.clone(), nearest(&lines, remove)))?;
                    lines.remove(found);
                    at = Some(found);
                }
                if let Some(restore) = &restore
                    && !lines.iter().any(|l| l.trim() == restore)
                {
                    let at = at.unwrap_or_else(|| {
                        lines.iter().position(|l| is_item(l)).unwrap_or(lines.len())
                    });
                    lines.insert(at.min(lines.len()), restore.clone());
                }
                let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                Ok((vec![(MEMORY.to_owned(), join_lines(&refs))], ()))
            })
            .await
    }

    /// 整份写一份文档（网页编辑器、恢复某一版）：`SOUL.md`、`MEMORY.md`、主题；共享的只有 `MEMORY.md`。
    /// `expected` 是编辑开始时的 revision：对不上就冲突（「它刚改过，看一下再存」）。
    pub async fn write_document(
        &self,
        path: &str,
        text: &str,
        expected: Option<u32>,
        change: DocChange,
        now: Timestamp,
    ) -> Result<(), DocError> {
        let path = self.writable_path(path)?;
        let text = normalized(text);
        if text.is_empty() && path != MEMORY {
            return Err(DocError::Empty);
        }
        self.docs
            .edit(&self.owner, &self.dir, change, now, |current| {
                if let Some(expected) = expected
                    && expected != current.revision(&path)
                {
                    return Err(DocError::Conflict);
                }
                Ok((vec![(path.clone(), text.clone())], ()))
            })
            .await
    }

    /// 恢复某一版：把它的正文存成新的一版（原因「恢复第 N 版」）。archive 也能恢复。
    pub async fn restore(
        &self,
        path: &str,
        revision: u32,
        expected: Option<u32>,
        change: DocChange,
        now: Timestamp,
    ) -> Result<(), DocError> {
        let key = self.key(path);
        let old = self
            .docs
            .repo()
            .revision(&key, revision)
            .await?
            .ok_or_else(|| DocError::Invalid(format!("{path} 没有第 {revision} 版")))?;
        let path = path.to_owned();
        self.docs
            .edit(&self.owner, &self.dir, change, now, |current| {
                if !current.docs.contains_key(&path) {
                    return Err(DocError::Invalid(format!("没有 {path}")));
                }
                if let Some(expected) = expected
                    && expected != current.revision(&path)
                {
                    return Err(DocError::Conflict);
                }
                Ok((vec![(path.clone(), old.content.clone())], ()))
            })
            .await
    }

    /// 能整份写的路径：`SOUL.md`、`MEMORY.md`、`memory/<主题>.md`；共享的只有 `MEMORY.md`。
    fn writable_path(&self, path: &str) -> Result<String, DocError> {
        let path = path.trim().trim_start_matches('/');
        if path == MEMORY || (!self.is_shared() && path == SOUL) {
            return Ok(path.to_owned());
        }
        if !self.is_shared()
            && let Some(topic) = path.strip_prefix("memory/")
        {
            return Ok(topic_doc(&valid_topic(topic)?));
        }
        Err(DocError::Invalid(format!("{path} 不能整份写")))
    }

    /// 整份换掉 `SOUL.md`。`expected` 是编辑开始时的 revision（网页防覆盖）；`None` 不查。
    pub async fn write_soul(
        &self,
        text: &str,
        expected: Option<u32>,
        change: DocChange,
        now: Timestamp,
    ) -> Result<(), DocError> {
        let text = normalized(text);
        self.docs
            .edit(&self.owner, &self.dir, change, now, |current| {
                if let Some(expected) = expected
                    && expected != current.revision(SOUL)
                {
                    return Err(DocError::Conflict);
                }
                Ok((vec![(SOUL.to_owned(), text.clone())], ()))
            })
            .await
    }

    /// `memory.write`：整份写一份主题文档。
    pub async fn write_topic(
        &self,
        topic: &str,
        text: &str,
        change: DocChange,
        now: Timestamp,
    ) -> Result<(), DocError> {
        let path = topic_doc(&valid_topic(topic)?);
        let text = normalized(text);
        if text.is_empty() {
            return Err(DocError::Empty);
        }
        self.docs
            .edit(&self.owner, &self.dir, change, now, |_| {
                Ok((vec![(path.clone(), text.clone())], ()))
            })
            .await
    }

    /// 测试用：整份存一版（作者 owner），等价于用户在网页上整份改。
    #[cfg(any(test, feature = "test-support"))]
    pub async fn put(&self, path: &str, text: &str) {
        let text = text.to_owned();
        let path = path.to_owned();
        self.docs
            .edit(
                &self.owner,
                &self.dir,
                DocChange::new(DocAuthor::Owner, "测试"),
                Timestamp::now(),
                |_| Ok((vec![(path, text)], ())),
            )
            .await
            .expect("测试存一版");
    }

    /// 往当月的 journal 记一行（日期放行首）。journal 不是文档，照旧追加文件。
    pub fn journal(&self, date: Date, text: &str) -> std::io::Result<()> {
        let path = self.journal_path(date);
        let mut current = read_if_exists(&path)?.unwrap_or_default();
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(&format!("{date} {text}\n"));
        atomic_write(&path, &current)
    }

    /// 应用 Tidy-up 校验过的改动：archive、主题、`MEMORY.md` 一次保存，再记 journal。
    /// `expected` 是校验时那份 `MEMORY.md`：这期间变了就整个放弃（返回 `Ok(false)`）。
    pub async fn commit_tidy(
        &self,
        expected: &str,
        applied: &tidy::Applied,
        date: Date,
        summary: &str,
        now: Timestamp,
    ) -> Result<bool, DocError> {
        let committed = self
            .docs
            .edit(
                &self.owner,
                &self.dir,
                DocChange::new(DocAuthor::TidyUp, format!("整理：{summary}")),
                now,
                |current| {
                    if current.text(MEMORY) != expected {
                        return Ok((Vec::new(), false));
                    }
                    let mut writes = Vec::new();
                    if !applied.archive.is_empty() {
                        writes.push((
                            ARCHIVE.to_owned(),
                            append(current.text(ARCHIVE), &applied.archive),
                        ));
                    }
                    for (topic, lines) in &applied.topics {
                        let path = topic_doc(topic);
                        let next = append_topic_lines(current.text(&path), topic, lines);
                        if next != current.text(&path) {
                            writes.push((path, next));
                        }
                    }
                    writes.push((MEMORY.to_owned(), applied.memory.clone()));
                    Ok((writes, true))
                },
            )
            .await?;
        if committed && let Err(error) = self.journal(date, summary) {
            tracing::warn!(%error, "整理存好了，journal 没记上");
        }
        Ok(committed)
    }
}

fn topic_doc(topic: &str) -> String {
    format!("memory/{topic}.md")
}

/// 主题名：不能空、不能带路径分隔、不能以 `.` 开头，`archive` / `journal` 留给 komo。
pub(crate) fn valid_topic(topic: &str) -> Result<String, DocError> {
    let topic = topic.trim().trim_end_matches(".md");
    if topic.is_empty()
        || topic.starts_with('.')
        || topic.contains(['/', '\\'])
        || topic.chars().count() > 64
        || ["archive", "journal"].contains(&topic)
    {
        return Err(DocError::Invalid(format!(
            "主题名「{topic}」用不了：一个词，不带 / 或开头的 .，archive 与 journal 是保留名"
        )));
    }
    Ok(topic.to_owned())
}

/// 写进 `MEMORY.md` 的一行：去掉首尾空白，不能是空的、不能跨行。
fn single_line(text: &str) -> Result<String, DocError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(DocError::Empty);
    }
    if text.contains('\n') || text.contains('\r') {
        return Err(DocError::Invalid("一次只写一行".into()));
    }
    Ok(text.to_owned())
}

/// 一行事实补成 `- YYYY-MM-DD …`：没有列表符号补上，没有日期补 `date`。
pub(crate) fn with_date(line: &str, date: Date) -> String {
    let body = line.strip_prefix("- ").unwrap_or(line).trim_start();
    if starts_with_date(body) {
        format!("- {body}")
    } else {
        format!("- {date} {body}")
    }
}

/// 一行事实：单行、补日期；带 `· until:` 的要是合法日期、不能早于今天。
fn fact_line(line: &str, date: Date) -> Result<String, DocError> {
    let line = with_date(&single_line(line)?, date);
    if line.contains(UNTIL_MARKER) {
        match until_of(&line) {
            None => {
                return Err(DocError::Invalid(
                    "到期日写成 `· until: YYYY-MM-DD`（放在行尾）".into(),
                ));
            }
            Some(until) if until < date => {
                return Err(DocError::Invalid(format!(
                    "到期日 {until} 已经过了（今天 {date}）"
                )));
            }
            Some(_) => {}
        }
    }
    Ok(line)
}

/// 行里 `· until: YYYY-MM-DD` 的日期；没有或写错是 `None`。
pub(crate) fn until_of(line: &str) -> Option<Date> {
    let (_, rest) = line.split_once(UNTIL_MARKER)?;
    let raw = rest.trim_start();
    let raw = raw.get(..10)?;
    starts_with_date(raw).then(|| raw.parse().ok()).flatten()
}

/// 逐字没找到时，最像 `wanted` 的至多三行（按共有的相邻字对数）。
fn nearest(lines: &[String], wanted: &str) -> Vec<String> {
    fn pairs(text: &str) -> BTreeSet<(char, char)> {
        let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    }
    let target = pairs(wanted);
    let mut scored: Vec<(usize, &String)> = lines
        .iter()
        .filter(|line| is_item(line))
        .map(|line| (pairs(line).intersection(&target).count(), line))
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored
        .into_iter()
        .take(3)
        .map(|(_, line)| line.trim().to_owned())
        .collect()
}

fn starts_with_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[..10].iter().enumerate().all(|(at, b)| match at {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// 一行事实的正文：去掉列表符号与行首日期。
pub(crate) fn fact_body(line: &str) -> &str {
    let line = line.trim();
    let line = line.strip_prefix("- ").unwrap_or(line).trim_start();
    if starts_with_date(line) {
        line[10..].trim_start()
    } else {
        line
    }
}

/// 再去掉行尾的 `· until:` / `· from:` 标记（`--until` 是 add 自动接在行尾的）。
fn loose_body(line: &str) -> &str {
    let body = fact_body(line);
    let cut = [UNTIL_MARKER, FROM_MARKER]
        .iter()
        .filter_map(|marker| body.find(marker))
        .min()
        .unwrap_or(body.len());
    body[..cut].trim_end()
}

/// 行尾的来源标记：`· from: …`。
const FROM_MARKER: &str = "· from:";

/// forget / replace 按原文找 `MEMORY.md` 里的一行，返回那一行（去掉首尾空白的原样）：
/// 1. 先逐字（首尾空白不算）：完整的一行，有几行一模一样的都算这一行；
/// 2. 逐字没有，去掉开头的「- 」与日期再比（`- 2026-12-17 X`、`2026-12-17 X`、`X` 都对得上 `- 2026-12-17 X`）；
/// 3. 还没有，再去掉行尾的 `· until:` / `· from:` 标记比。
///
/// 宽松的两步各自只在恰好对上一行时才算；对上几行就报 [`DocError::Ambiguous`] 列出候选，一行都不动。
fn find_line(lines: &[String], wanted: &str, dir: &str) -> Result<String, DocError> {
    if lines.iter().any(|l| l.trim() == wanted) {
        return Ok(wanted.to_owned());
    }
    for key in [fact_body as fn(&str) -> &str, loose_body] {
        let target = key(wanted);
        if target.is_empty() {
            continue;
        }
        let mut hits: Vec<String> = Vec::new();
        for line in lines.iter().filter(|l| is_item(l) && key(l) == target) {
            let line = line.trim().to_owned();
            if !hits.contains(&line) {
                hits.push(line);
            }
        }
        match hits.len() {
            0 => continue,
            1 => return Ok(hits.remove(0)),
            _ => return Err(DocError::Ambiguous(wanted.to_owned(), hits)),
        }
    }
    Err(DocError::NotFound(dir.to_owned(), nearest(lines, wanted)))
}

/// 去掉列表符号与行首日期后比较：同一句话换了日期也算已经有了。
fn same_fact(existing: &str, line: &str) -> bool {
    is_item(existing) && fact_body(existing) == fact_body(line)
}

fn normalized(text: &str) -> String {
    let mut text = strip_header(text).trim_end().to_owned();
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

/// archive 里一行：`[日期 原因] 原文`。
pub(crate) fn archive_entry(date: Date, reason: &str, line: &str) -> String {
    format!("[{date} {reason}] {line}")
}

pub(crate) fn join_lines(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

fn append(text: &str, lines: &[String]) -> String {
    let mut text = text.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn append_topic_lines(existing: &str, topic: &str, lines: &[String]) -> String {
    let has_existing = !existing.trim().is_empty();
    let seen: BTreeSet<&str> = existing.lines().map(str::trim).collect();
    let fresh: Vec<String> = lines
        .iter()
        .enumerate()
        .filter(|(idx, line)| {
            let trimmed = line.trim();
            !trimmed.is_empty()
                && !seen.contains(trimmed)
                && !(*idx == 0 && has_existing && trimmed.starts_with("# "))
        })
        .map(|(_, line)| line.clone())
        .collect();
    if fresh.is_empty() {
        return existing.to_owned();
    }
    let mut to_append = Vec::new();
    if !has_existing && !fresh[0].trim_start().starts_with("# ") {
        to_append.push(format!("# {topic}"));
    }
    to_append.extend(fresh);
    append(existing, &to_append)
}

/// 投影文件的全文：一行说明 + 正文。
fn projection(content: &str) -> String {
    format!("{PROJECTION_HEADER}\n{content}")
}

/// 读回来的文件去掉投影说明那一行（导入旧文件、或有人把投影内容原样贴回来时）。
fn strip_header(text: &str) -> String {
    if !text.starts_with(PROJECTION_MARK) {
        return text.to_owned();
    }
    text.split_once('\n')
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default()
}

fn project(dir: &Path, doc: &BotDoc) -> std::io::Result<()> {
    atomic_write(&dir.join(&doc.key.path), &projection(&doc.content))
}

/// 旧目录里的主题文件（`memory/*.md`，不含 `archive.md`）。
fn legacy_topics(dir: &Path) -> std::io::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir.join("memory")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".md"))
        else {
            continue;
        };
        if valid_topic(name).is_err() || !path.is_file() {
            continue;
        }
        out.push((name.to_owned(), fs::read_to_string(&path)?));
    }
    out.sort();
    Ok(out)
}

fn read_if_exists(path: &Path) -> std::io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn atomic_write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    // 覆盖已有文件时带上原来的权限，别让 rename 把它换成 umask 默认值。
    if let Ok(metadata) = fs::metadata(path) {
        file.set_permissions(metadata.permissions())?;
    }
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

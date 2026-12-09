//! bot 的文档（`docs/memory-redesign.md` §4）：`SOUL.md`、`MEMORY.md`、`memory/archive.md`、`memory/<主题>.md`
//! 存在 `aux.db`（`bot_documents` + 每一版的 `bot_document_revisions`），**库里的为准**；
//! `{bot_dir}`（`<数据目录>/bots/<slug>`）下的同名文件是投影，给 worker、`cat` 与下载看，直接改不会生效。
//!
//! 写入只走这里（`komo memory` / `komo soul`、网页、Tidy-up）：读改写过同一把进程内的锁，
//! 一次保存是一个事务、每份文档带期望 revision；存完更新缓存、再写投影。读走缓存，同步、不碰库，
//! 所以装配提示（同步的 `sections::build`）照旧能读。
//!
//! `memory/journal/YYYY-MM.md` 不是文档，照旧是 komo 追加的文件（结案时记一行）。
//!
//! 旧版直接改文件、靠 `memory/.seen` 把悄悄删掉的行放回；文档进库之后没人能绕开这里改，那一套删了。
//! 启动时 [`BotDocs::import_legacy`] 把还没进库的 bot 的旧文件导成第一版（原样另存一份在 `.pre-db-<日期>/`）。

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
use komo_kernel::types::bot_doc::{BotDoc, DocAuthor, DocChange, DocKey, DocWrite};

pub const SOUL: &str = "SOUL.md";
pub const MEMORY: &str = "MEMORY.md";
pub const ARCHIVE: &str = "memory/archive.md";

/// 投影文件的第一行：`cat` 的人和模型一眼知道改它没用。
pub const PROJECTION_HEADER: &str =
    "<!-- komo 生成：直接改这个文件不会生效，用 komo memory / komo soul 改 -->";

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
    #[error(
        "MEMORY.md 里没有这一行（要逐字一样）：先 komo memory read（或 cat {0}/MEMORY.md）复制原文"
    )]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("它刚被改过：重新读一遍再改")]
    Conflict,
    #[error("{0}")]
    Io(String),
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

    fn docs_of(&self, bot: &str) -> Vec<BotDoc> {
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .filter(|doc| doc.key.bot == bot)
            .cloned()
            .collect()
    }

    fn has_any(&self, bot: &str) -> bool {
        self.cache
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .any(|key| key.bot == bot)
    }

    /// 读改写一次：持锁时 `edit` 拿到这个 bot 此刻的文档（路径 → 正文），返回要写的（路径 → 新全文）；
    /// 每份带它此刻的 revision 作期望值，一个事务存完，再更新缓存、写投影。返回 `edit` 给的结果。
    async fn edit<T>(
        &self,
        bot: &str,
        dir: &Path,
        change: DocChange,
        now: Timestamp,
        edit: impl FnOnce(&Current) -> Result<(Vec<(String, String)>, T), DocError>,
    ) -> Result<T, DocError> {
        let _guard = self.write.lock().await;
        let current = Current {
            docs: self
                .docs_of(bot)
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
                key: DocKey::bot(bot, &path),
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

/// 一个 bot 的文档：同步读缓存，异步写。`dir` 只用来写投影与 journal。
#[derive(Clone)]
pub struct BotFiles {
    docs: Arc<BotDocs>,
    bot: String,
    dir: PathBuf,
}

impl BotFiles {
    pub fn new(docs: Arc<BotDocs>, bot: &str, dir: PathBuf) -> Self {
        BotFiles {
            docs,
            bot: bot.to_owned(),
            dir,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn bot(&self) -> &str {
        &self.bot
    }

    pub fn memory_path(&self) -> PathBuf {
        self.dir.join(MEMORY)
    }

    pub fn archive_path(&self) -> PathBuf {
        self.dir.join(ARCHIVE)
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
            .get(&DocKey::bot(&self.bot, path))
            .map(|doc| doc.content)
            .unwrap_or_default()
    }

    /// 一份文档此刻的 revision；还没有 = 0。
    pub fn revision(&self, path: &str) -> u32 {
        self.docs
            .get(&DocKey::bot(&self.bot, path))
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
            .docs_of(&self.bot)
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
            .get(&DocKey::bot(&self.bot, &topic_doc(name)))
            .map(|doc| doc.content)
    }

    /// 把这个 bot 的投影文件校回库里的样子（装配提示前调）：被直接改过、删掉的都写回去。返回写回了几份。
    pub fn project(&self) -> usize {
        let mut fixed = 0;
        for doc in self.docs.docs_of(&self.bot) {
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

    /// `komo memory add`：加一行到 `MEMORY.md` 顶部（标题之后）。没写日期补上 `date`；已经有同一句就不再加。
    /// 返回实际写下的那一行；`None` = 已经有了。
    pub async fn add_memory_line(
        &self,
        line: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<Option<String>, DocError> {
        let line = with_date(&single_line(line)?, date);
        self.docs
            .edit(&self.bot, &self.dir, change, now, |current| {
                let memory = current.text(MEMORY);
                if memory.lines().any(|existing| same_fact(existing, &line)) {
                    return Ok((Vec::new(), None));
                }
                let next = insert_after_headings(memory, std::slice::from_ref(&line));
                Ok((vec![(MEMORY.to_owned(), next)], Some(line.clone())))
            })
            .await
    }

    /// `komo memory forget`：逐字匹配的行移到 `memory/archive.md`。返回移走了几行。
    pub async fn forget(
        &self,
        fact: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<usize, DocError> {
        let fact = single_line(fact)?;
        let dir = self.dir.display().to_string();
        self.docs
            .edit(&self.bot, &self.dir, change, now, |current| {
                let memory = current.text(MEMORY);
                let (kept, gone): (Vec<&str>, Vec<&str>) =
                    memory.lines().partition(|line| line.trim() != fact);
                if gone.is_empty() {
                    return Err(DocError::NotFound(dir));
                }
                let entries: Vec<String> = gone
                    .iter()
                    .map(|line| archive_entry(date, "forget", line.trim()))
                    .collect();
                Ok((
                    vec![
                        (ARCHIVE.to_owned(), append(current.text(ARCHIVE), &entries)),
                        (MEMORY.to_owned(), join_lines(&kept)),
                    ],
                    gone.len(),
                ))
            })
            .await
    }

    /// `komo memory replace`：旧行（逐字匹配）进 `memory/archive.md`（原因 `replace`），新行写在原位。
    /// 新行没写日期补上 `date`。返回写下的新行。
    pub async fn replace_memory_line(
        &self,
        old: &str,
        new: &str,
        date: Date,
        change: DocChange,
        now: Timestamp,
    ) -> Result<String, DocError> {
        let old = single_line(old)?;
        let new = with_date(&single_line(new)?, date);
        let dir = self.dir.display().to_string();
        self.docs
            .edit(&self.bot, &self.dir, change, now, |current| {
                let memory = current.text(MEMORY);
                let first = memory
                    .lines()
                    .position(|line| line.trim() == old)
                    .ok_or(DocError::NotFound(dir))?;
                let already = memory.lines().any(|line| line.trim() == new);
                let mut gone = Vec::new();
                let mut kept: Vec<&str> = Vec::new();
                for (at, line) in memory.lines().enumerate() {
                    if line.trim() != old {
                        kept.push(line);
                    } else {
                        gone.push(archive_entry(date, "replace", line.trim()));
                        if at == first && !already {
                            kept.push(&new);
                        }
                    }
                }
                Ok((
                    vec![
                        (ARCHIVE.to_owned(), append(current.text(ARCHIVE), &gone)),
                        (MEMORY.to_owned(), join_lines(&kept)),
                    ],
                    new.clone(),
                ))
            })
            .await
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
            .edit(&self.bot, &self.dir, change, now, |current| {
                if let Some(expected) = expected
                    && expected != current.revision(SOUL)
                {
                    return Err(DocError::Conflict);
                }
                Ok((vec![(SOUL.to_owned(), text.clone())], ()))
            })
            .await
    }

    /// `komo memory write <主题>`：整份写一份主题文档。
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
            .edit(&self.bot, &self.dir, change, now, |_| {
                Ok((vec![(path.clone(), text.clone())], ()))
            })
            .await
    }

    /// 测试用：整份存一版（作者 owner），等价于主人在网页上整份改。
    #[cfg(test)]
    pub(crate) async fn put(&self, path: &str, text: &str) {
        let text = text.to_owned();
        let path = path.to_owned();
        self.docs
            .edit(
                &self.bot,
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
                &self.bot,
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

fn starts_with_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 10
        && bytes[..10].iter().enumerate().all(|(at, b)| match at {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// 去掉列表符号与行首日期后比较：同一句话换了日期也算已经有了。
fn same_fact(existing: &str, line: &str) -> bool {
    fn body(line: &str) -> &str {
        let line = line.trim();
        let line = line.strip_prefix("- ").unwrap_or(line).trim_start();
        if starts_with_date(line) {
            line[10..].trim_start()
        } else {
            line
        }
    }
    is_item(existing) && body(existing) == body(line)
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

fn insert_after_headings(text: &str, lines: &[String]) -> String {
    let mut out: Vec<&str> = text.lines().collect();
    let at = out
        .iter()
        .position(|line| is_item(line))
        .unwrap_or(out.len());
    for (offset, line) in lines.iter().enumerate() {
        out.insert(at + offset, line);
    }
    join_lines(&out)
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
    text.strip_prefix(PROJECTION_HEADER)
        .map(|rest| rest.strip_prefix('\n').unwrap_or(rest))
        .unwrap_or(text)
        .to_owned()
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

pub(crate) fn atomic_write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

//! `{bot_dir}` 里的文件（`docs/lean.md` §7.9、§9.8）：`SOUL.md`、`MEMORY.md`、`memory/<主题>.md`、
//! `memory/archive.md`、`memory/journal/YYYY-MM.md`。每个 bot 一份，目录是 `<数据目录>/bots/<slug>`。
//!
//! 模型在对话里直接写 `MEMORY.md` 的新行；删或换用 `komo memory forget`，被删的行进 `archive.md`。
//! 用别的方式删掉的行，装配提示时放回去：判断靠 `memory/.seen`（上一次装配时 `MEMORY.md` 的样子）——
//! 上次在、这次不在、也不在 archive 和主题文件里，就是被悄悄删掉的。
//!
//! 所有写都过同一把进程内的锁（Gateway 是唯一开状态的进程），一个文件一次原子替换：先写临时文件、
//! sync，再 rename。多个文件的改动按"先落去处、最后改 `MEMORY.md`"排序，中途崩了只会多一份而不会丢。

pub mod tidy;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::civil::Date;

static LOCK: Mutex<()> = Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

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

/// 一行是不是"一件事"：非空、不是标题。标题和空行只是排版，Tidy-up 与放回都不管它们。
pub(crate) fn is_item(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ForgetError {
    #[error("要忘掉哪一行：--fact 写 MEMORY.md 里那一行的原文")]
    Empty,
    #[error("MEMORY.md 里没有这一行，先 cat {0}/MEMORY.md 复制原文")]
    NotFound(String),
    #[error("{0}")]
    Io(String),
}

pub struct BotFiles {
    dir: PathBuf,
}

impl BotFiles {
    pub fn new(dir: PathBuf) -> Self {
        BotFiles { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn memory_path(&self) -> PathBuf {
        self.dir.join("MEMORY.md")
    }

    fn memory_dir(&self) -> PathBuf {
        self.dir.join("memory")
    }

    pub fn archive_path(&self) -> PathBuf {
        self.memory_dir().join("archive.md")
    }

    pub fn topic_path(&self, topic: &str) -> PathBuf {
        self.memory_dir().join(format!("{topic}.md"))
    }

    fn seen_path(&self) -> PathBuf {
        self.memory_dir().join(".seen")
    }

    pub fn journal_path(&self, date: Date) -> PathBuf {
        self.memory_dir()
            .join("journal")
            .join(format!("{:04}-{:02}.md", date.year(), date.month()))
    }

    pub fn soul_path(&self) -> PathBuf {
        self.dir.join("SOUL.md")
    }

    /// `SOUL.md` 的正文；没有这个文件就是空的。
    pub fn read_soul(&self) -> std::io::Result<String> {
        read_or_empty(&self.soul_path())
    }

    /// `MEMORY.md` 的正文；没有这个文件就是空的。
    pub fn read_memory(&self) -> std::io::Result<String> {
        read_or_empty(&self.memory_path())
    }

    /// 主题文件（`memory/*.md`，不含 `archive.md`）：名字与正文，按名字排。
    pub fn topics(&self) -> std::io::Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(self.memory_dir()) {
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
            if name == "archive" || !path.is_file() {
                continue;
            }
            out.push((name.to_owned(), fs::read_to_string(&path)?));
        }
        out.sort();
        Ok(out)
    }

    /// 装配提示前调：把被悄悄删掉的行放回 `MEMORY.md`（顶部，标题之后），再把现在的样子记成 `.seen`。
    /// 返回放回的行。
    pub fn restore_missing(&self) -> std::io::Result<Vec<String>> {
        let _guard = locked();
        let current = read_or_empty(&self.memory_path())?;
        let seen = read_or_empty(&self.seen_path())?;
        let present: BTreeSet<&str> = current
            .lines()
            .filter(|line| is_item(line))
            .map(str::trim)
            .collect();
        let archive = read_or_empty(&self.archive_path())?;
        let topics = self.topics()?;
        let mut restored: Vec<String> = Vec::new();
        for line in seen.lines().filter(|line| is_item(line)) {
            let line = line.trim();
            if present.contains(line)
                || restored.iter().any(|done| done == line)
                || is_archived(&archive, line)
                || topics
                    .iter()
                    .any(|(_, text)| text.lines().any(|other| other.trim() == line))
            {
                continue;
            }
            restored.push(line.to_owned());
        }
        let next = if restored.is_empty() {
            current
        } else {
            let text = insert_after_headings(&current, &restored);
            atomic_write(&self.memory_path(), &text)?;
            text
        };
        if next != seen {
            atomic_write(&self.seen_path(), &next)?;
        }
        Ok(restored)
    }

    /// `komo memory forget --fact`：逐字匹配的行移到 `archive.md`。返回移走了几行。
    pub fn forget(&self, fact: &str, date: Date) -> Result<usize, ForgetError> {
        let fact = fact.trim();
        if fact.is_empty() {
            return Err(ForgetError::Empty);
        }
        let _guard = locked();
        let io = |error: std::io::Error| ForgetError::Io(error.to_string());
        let current = read_or_empty(&self.memory_path()).map_err(io)?;
        let (kept, gone): (Vec<&str>, Vec<&str>) =
            current.lines().partition(|line| line.trim() != fact);
        if gone.is_empty() {
            return Err(ForgetError::NotFound(self.dir.display().to_string()));
        }
        let entries: Vec<String> = gone
            .iter()
            .map(|line| archive_entry(date, "forget", line.trim()))
            .collect();
        append_lines(&self.archive_path(), &entries).map_err(io)?;
        atomic_write(&self.memory_path(), &join_lines(&kept)).map_err(io)?;
        Ok(gone.len())
    }

    /// 网页上整份换掉 `SOUL.md`（一个文件、一次原子替换）。它是 bot 的身份说明，不像 `MEMORY.md` 有"被悄悄删掉
    /// 放回"的机制，所以直接写。
    pub fn write_soul(&self, text: &str) -> std::io::Result<()> {
        let _guard = locked();
        let mut text = text.trim_end().to_owned();
        if !text.is_empty() {
            text.push('\n');
        }
        atomic_write(&self.soul_path(), &text)
    }

    /// 网页上给 `MEMORY.md` 末尾加一行；这一行已经在就什么都不做。
    pub fn add_memory_line(&self, line: &str) -> Result<(), ForgetError> {
        let line = single_line(line)?;
        let _guard = locked();
        let io = |error: std::io::Error| ForgetError::Io(error.to_string());
        let mut current = read_or_empty(&self.memory_path()).map_err(io)?;
        if current.lines().any(|existing| existing.trim() == line) {
            return Ok(());
        }
        if !current.is_empty() && !current.ends_with('\n') {
            current.push('\n');
        }
        current.push_str(&line);
        current.push('\n');
        atomic_write(&self.memory_path(), &current).map_err(io)
    }

    /// 网页上换一行：旧行（逐字匹配）按 `forget` 的方式进 `archive.md`（原因 `replace`），新行写在原位。
    /// 先写 archive、再改 `MEMORY.md`：中途崩了只会多一份，旧行不会既不在文件里又不在 archive 里而被放回。
    pub fn replace_memory_line(&self, old: &str, new: &str, date: Date) -> Result<(), ForgetError> {
        let old = single_line(old)?;
        let new = single_line(new)?;
        let _guard = locked();
        let io = |error: std::io::Error| ForgetError::Io(error.to_string());
        let current = read_or_empty(&self.memory_path()).map_err(io)?;
        let first = current
            .lines()
            .position(|line| line.trim() == old)
            .ok_or_else(|| ForgetError::NotFound(self.dir.display().to_string()))?;
        let already = current.lines().any(|line| line.trim() == new);
        let mut gone = Vec::new();
        let mut kept: Vec<&str> = Vec::new();
        for (at, line) in current.lines().enumerate() {
            if line.trim() != old {
                kept.push(line);
            } else {
                gone.push(archive_entry(date, "replace", line.trim()));
                if at == first && !already {
                    kept.push(&new);
                }
            }
        }
        append_lines(&self.archive_path(), &gone).map_err(io)?;
        atomic_write(&self.memory_path(), &join_lines(&kept)).map_err(io)?;
        Ok(())
    }

    /// 往当月的 journal 记一行（日期放行首）。
    pub fn journal(&self, date: Date, text: &str) -> std::io::Result<()> {
        let _guard = locked();
        append_lines(&self.journal_path(date), &[format!("{date} {text}")])
    }

    /// 应用 Tidy-up 校验过的改动：先写 archive 与主题文件，最后改 `MEMORY.md`，再记 journal。
    /// `expected` 是校验时那份 `MEMORY.md`：文件在这期间变了就整个放弃（返回 `Ok(false)`）。
    pub fn commit_tidy(
        &self,
        expected: &str,
        applied: &tidy::Applied,
        date: Date,
        summary: &str,
    ) -> std::io::Result<bool> {
        let _guard = locked();
        if read_or_empty(&self.memory_path())? != expected {
            return Ok(false);
        }
        append_lines(&self.archive_path(), &applied.archive)?;
        for (topic, lines) in &applied.topics {
            append_topic_lines(&self.topic_path(topic), topic, lines)?;
        }
        atomic_write(&self.memory_path(), &applied.memory)?;
        append_lines(&self.journal_path(date), &[format!("{date} {summary}")])?;
        Ok(true)
    }
}

/// 网页上写进 `MEMORY.md` 的一行：去掉首尾空白，不能是空的、不能是标题、不能跨行。
fn single_line(text: &str) -> Result<String, ForgetError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ForgetError::Empty);
    }
    if text.contains('\n') || text.contains('\r') {
        return Err(ForgetError::Io("一次只写一行".into()));
    }
    Ok(text.to_owned())
}

/// archive 里一行：`[日期 原因] 原文`。判断"是不是 forget 过"就看行尾是不是 `] 原文`。
pub(crate) fn archive_entry(date: Date, reason: &str, line: &str) -> String {
    format!("[{date} {reason}] {line}")
}

fn is_archived(archive: &str, line: &str) -> bool {
    let tail = format!("] {line}");
    archive
        .lines()
        .any(|entry| entry.trim_end().ends_with(&tail))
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

fn read_or_empty(path: &Path) -> std::io::Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error),
    }
}

fn append_topic_lines(path: &Path, topic: &str, lines: &[String]) -> std::io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let existing = read_or_empty(path)?;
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
        return Ok(());
    }
    let mut to_append = Vec::new();
    if !has_existing && !fresh[0].trim_start().starts_with("# ") {
        to_append.push(format!("# {topic}"));
    }
    to_append.extend(fresh);
    append_lines(path, &to_append)
}

fn append_lines(path: &Path, lines: &[String]) -> std::io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut text = read_or_empty(path)?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    atomic_write(path, &text)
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

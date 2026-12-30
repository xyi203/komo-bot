//! bot 的文档（`docs/memory-redesign.md` §4）：`SOUL.md`、`MEMORY.md`、`memory/archive.md`、`memory/<主题>.md`
//! 存在库里，每次保存整份留一版；`{bot_dir}` 下的同名文件只是投影。

use jiff::Timestamp;

/// 文档归谁：某个 bot，或所有 bot 共用（共享记忆「关于用户」，`docs/memory-redesign.md` §3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DocScope {
    Bot,
    Shared,
}

impl DocScope {
    pub fn as_str(self) -> &'static str {
        match self {
            DocScope::Bot => "bot",
            DocScope::Shared => "shared",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "bot" => Some(DocScope::Bot),
            "shared" => Some(DocScope::Shared),
            _ => None,
        }
    }
}

/// 一份文档的身份：作用域、bot（UUID；共享时为空）、相对 `{bot_dir}` 的路径（`MEMORY.md`、`memory/x.md`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocKey {
    pub scope: DocScope,
    pub bot: String,
    pub path: String,
}

impl DocKey {
    pub fn bot(bot: &str, path: &str) -> Self {
        DocKey {
            scope: DocScope::Bot,
            bot: bot.to_owned(),
            path: path.to_owned(),
        }
    }

    /// 共享文档：`bot` 为空串。
    pub fn shared(path: &str) -> Self {
        DocKey {
            scope: DocScope::Shared,
            bot: String::new(),
            path: path.to_owned(),
        }
    }
}

/// 一份文档此刻的样子。`revision` 从 1 起，每保存一次加一。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDoc {
    pub key: DocKey,
    pub content: String,
    pub revision: u32,
    pub updated_at: Timestamp,
}

/// 谁改的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocAuthor {
    /// 用户：网页或不在 Run 里的 CLI。
    Owner,
    /// 模型：Run 里的 `tools.memory` / `memory.write`。
    Model,
    TidyUp,
    /// komo 自己：迁移。
    System,
}

impl DocAuthor {
    pub fn as_str(self) -> &'static str {
        match self {
            DocAuthor::Owner => "owner",
            DocAuthor::Model => "model",
            DocAuthor::TidyUp => "tidy_up",
            DocAuthor::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "owner" => Some(DocAuthor::Owner),
            "model" => Some(DocAuthor::Model),
            "tidy_up" => Some(DocAuthor::TidyUp),
            "system" => Some(DocAuthor::System),
            _ => None,
        }
    }
}

/// 一次保存的来历：记在每一版修订上（回执与撤销靠它，`docs/memory-redesign.md` §7）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocChange {
    pub author: DocAuthor,
    /// 在哪个会话、哪个 Run 里改的；用户在网页改时为空。
    pub session: Option<String>,
    pub run: Option<String>,
    /// 一句原因：「记住一行」「忘掉一行」「整理」「迁移」……
    pub reason: String,
}

impl DocChange {
    pub fn new(author: DocAuthor, reason: impl Into<String>) -> Self {
        DocChange {
            author,
            session: None,
            run: None,
            reason: reason.into(),
        }
    }
}

/// 一次保存里的一份文档：新全文，以及预期它当前的 revision（`None` = 不查；`Some(0)` = 预期还没有这份）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocWrite {
    pub key: DocKey,
    pub content: String,
    pub expected: Option<u32>,
}

/// 修订表里的一版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocRevision {
    pub revision: u32,
    pub content: String,
    pub change: DocChange,
    pub created_at: Timestamp,
}

/// 某个会话里存的一版，连同它的上一版正文（回执按行比对用，`docs/memory-redesign.md` §7）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDocRevision {
    pub key: DocKey,
    pub revision: DocRevision,
    /// 这份文档上一版的正文；这一版是第 1 版时为空。
    pub before: String,
}

//! `bot_document_revisions`：bot 文档的每一版（`docs/memory-redesign.md` §4）。只追加。

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "bot_document_revisions"]
pub struct BotDocumentRevisionRow {
    #[key]
    pub id: String,
    pub document_id: String,
    pub revision: i64,
    pub content: String,
    /// `DocAuthor`：owner / model / tidy_up / system。
    pub author: String,
    /// 改它的会话与 Run；用户在网页改时为空串。
    pub session_id: String,
    pub run_id: String,
    pub reason: String,
    pub created_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "bot_document_revisions",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "bot_document_revisions" ("id" TEXT NOT NULL, "document_id" TEXT NOT NULL, "revision" INTEGER NOT NULL, "content" TEXT NOT NULL, "author" TEXT NOT NULL, "session_id" TEXT NOT NULL, "run_id" TEXT NOT NULL, "reason" TEXT NOT NULL, "created_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("document_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("revision", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("content", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("author", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("session_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("run_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("reason", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
];

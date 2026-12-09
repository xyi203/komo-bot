//! `bot_documents`：bot 的文档当前版（`docs/memory-redesign.md` §4）。一份文档一行。

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "bot_documents"]
pub struct BotDocumentRow {
    #[key]
    pub id: String,
    /// `DocScope`：bot / shared。
    pub scope: String,
    /// bot 的 UUID；共享文档为空串。
    pub bot_id: String,
    /// 相对 `{bot_dir}` 的路径：`SOUL.md`、`MEMORY.md`、`memory/archive.md`、`memory/<主题>.md`。
    pub path: String,
    pub content: String,
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "bot_documents",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "bot_documents" ("id" TEXT NOT NULL, "scope" TEXT NOT NULL, "bot_id" TEXT NOT NULL, "path" TEXT NOT NULL, "content" TEXT NOT NULL, "revision" INTEGER NOT NULL, "created_at" INTEGER NOT NULL, "updated_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("scope", "TEXT NOT NULL DEFAULT 'bot'"),
    ColumnSpec::new("bot_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("path", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("content", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("revision", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("updated_at", "INTEGER NOT NULL DEFAULT 0"),
];

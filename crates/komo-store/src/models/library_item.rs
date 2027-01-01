//! `library_items`：资料库的一条（`docs/library.md`），属于一个 bot。文件的内容在磁盘上，历次版本在 `library_versions`。

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "library_items"]
pub struct LibraryItemRow {
    #[key]
    pub id: String,
    /// bot 的 UUID。bot 改名、删除都不动它。
    pub bot_id: String,
    /// `file` / `link`。
    pub kind: String,
    /// 认「同一样东西」用的：文件的原路径，或网址。
    pub source: String,
    pub title: String,
    pub starred: bool,
    /// 最新一版。
    pub version: i64,
    /// 最新一版是从哪段对话放进来的。
    pub session_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "library_items",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "library_items" ("id" TEXT NOT NULL, "bot_id" TEXT NOT NULL, "kind" TEXT NOT NULL, "source" TEXT NOT NULL, "title" TEXT NOT NULL, "starred" BOOLEAN NOT NULL, "version" INTEGER NOT NULL, "session_id" TEXT NOT NULL, "created_at" INTEGER NOT NULL, "updated_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("bot_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("kind", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("source", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("title", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("starred", "BOOLEAN NOT NULL DEFAULT 0"),
    ColumnSpec::new("version", "INTEGER NOT NULL DEFAULT 1"),
    ColumnSpec::new("session_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("updated_at", "INTEGER NOT NULL DEFAULT 0"),
];

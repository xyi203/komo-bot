//! `library_versions`：资料库里一个文件的历次版本，只增不改。链接没有版本行。

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "library_versions"]
pub struct LibraryVersionRow {
    /// 也是磁盘上放这一版的目录名。
    #[key]
    pub id: String,
    pub item_id: String,
    pub version: i64,
    pub file_name: String,
    pub size_bytes: i64,
    /// 内容的 SHA-256：内容没变就不算新的一版。
    pub digest: String,
    pub session_id: String,
    pub created_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "library_versions",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "library_versions" ("id" TEXT NOT NULL, "item_id" TEXT NOT NULL, "version" INTEGER NOT NULL, "file_name" TEXT NOT NULL, "size_bytes" INTEGER NOT NULL, "digest" TEXT NOT NULL, "session_id" TEXT NOT NULL, "created_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("item_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("version", "INTEGER NOT NULL DEFAULT 1"),
    ColumnSpec::new("file_name", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("size_bytes", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("digest", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("session_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
];

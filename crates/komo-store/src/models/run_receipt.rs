//! `run_receipts`：一轮（Run）里建了定时，要在那一轮回复下面出一行回执（`docs/redesign-product.md` §4.2）。
//! 派出 worker 不记在这里：任务会话自己带着派出它的会话与 Run（请求键 `cli:{run}:…`），读的时候现推。

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "run_receipts"]
pub struct RunReceiptRow {
    #[key]
    pub id: String,
    /// 登记命令的请求键：同一条命令重发只记一行。
    pub request_key: String,
    pub session_id: String,
    pub run_id: String,
    /// `automation`。
    pub kind: String,
    /// 定时 id（一次性的是短号）。
    pub target: String,
    pub title: String,
    pub detail: String,
    pub created_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "run_receipts",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "run_receipts" ("id" TEXT NOT NULL, "request_key" TEXT NOT NULL, "session_id" TEXT NOT NULL, "run_id" TEXT NOT NULL, "kind" TEXT NOT NULL, "target" TEXT NOT NULL, "title" TEXT NOT NULL, "detail" TEXT NOT NULL, "created_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("request_key", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("session_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("run_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("kind", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("target", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("title", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("detail", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
];

use super::{ColumnSpec, TableSpec};

#[derive(Debug, toasty::Model)]
#[table = "suggestions"]
pub struct SuggestionRow {
    #[key]
    pub id: String,
    pub handle: String,
    pub seq: i64,
    pub agent: String,
    pub run_id: String,
    pub request_key: String,
    pub title: String,
    pub why: String,
    pub ask: String,
    pub link: Option<String>,
    pub item_id: Option<String>,
    pub status: String,
    pub created_at: i64,
    pub decided_at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "suggestions",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "suggestions" ("id" TEXT NOT NULL, "handle" TEXT NOT NULL, "seq" INTEGER NOT NULL, "agent" TEXT NOT NULL, "run_id" TEXT NOT NULL, "request_key" TEXT NOT NULL, "title" TEXT NOT NULL, "why" TEXT NOT NULL, "ask" TEXT NOT NULL, "link" TEXT, "item_id" TEXT, "status" TEXT NOT NULL, "created_at" INTEGER NOT NULL, "decided_at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("handle", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("seq", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("agent", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("run_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("request_key", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("title", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("why", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("ask", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("link", "TEXT"),
    ColumnSpec::new("item_id", "TEXT"),
    ColumnSpec::new("status", "TEXT NOT NULL DEFAULT 'pending'"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("decided_at", "INTEGER NOT NULL DEFAULT 0"),
];

//! \`matter_events\`：事项的历史（建出、换状态），只追加。耐久表。

use super::{ColumnSpec, TableSpec};

/// 事项历史的一条。由 \`ItemRepo::put\` 在写事项的同一次写入里记。
#[derive(Debug, toasty::Model)]
#[table = "matter_events"]
pub struct ItemEventRow {
    #[key]
    pub id: String,
    pub item_id: String,
    /// \`ItemEventKind\`：created / state。
    pub kind: String,
    /// 换状态前的状态；\`created\` 为空。
    pub from_state: Option<String>,
    pub to_state: String,
    /// 这次写入新带的证据所在的会话（谁做的）；没有为空。
    pub session: Option<String>,
    pub at: i64,
}

pub const SPEC: TableSpec = TableSpec {
    name: "matter_events",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "matter_events" ("id" TEXT NOT NULL, "item_id" TEXT NOT NULL, "kind" TEXT NOT NULL, "from_state" TEXT, "to_state" TEXT NOT NULL, "session" TEXT, "at" INTEGER NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("item_id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("kind", "TEXT NOT NULL DEFAULT 'state'"),
    ColumnSpec::new("from_state", "TEXT"),
    ColumnSpec::new("to_state", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("session", "TEXT"),
    ColumnSpec::new("at", "INTEGER NOT NULL DEFAULT 0"),
];

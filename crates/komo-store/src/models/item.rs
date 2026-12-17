//! `matters`：Item（`docs/slim.md` §6）。耐久表。表名与旧列都不改、不删（Turso 删列不可靠）：旧列新代码
//! 不再读写（读取时折进说明 / 关联资源，写回时清空），只新增 `links`。

use super::{ColumnSpec, TableSpec};

/// 一个 Item。`kind` 是旧时目标 / 领域的区分，新代码不再读写（写入给默认值 `goal`）。
#[derive(Debug, toasty::Model)]
#[table = "matters"]
pub struct ItemRow {
    #[key]
    pub id: String,
    pub revision: i64,
    /// `ItemKind`：goal / area。
    pub kind: String,
    pub title: String,
    /// `ItemStatus`：planned / in_progress / waiting / needs_you / done / canceled；读取时也认旧值
    /// （active / parked / dropped / retired），写回落成新值。
    pub state: String,
    /// 只给 goal：下一步。
    pub next: Option<String>,
    /// 只给 goal：在等谁、等什么。
    pub waiting_for: Option<String>,
    /// 只给 goal：截止日期，`YYYY-MM-DD`。
    pub due: Option<String>,
    /// 只给 area：要维持的标准。
    pub standard: Option<String>,
    /// `Vec<Evidence>` 的 JSON，追加不改。
    pub evidence: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// `0` = 未结案。
    pub closed_at: i64,
    /// `Vec<ItemTrigger>` 的 JSON（P1e，附加列）。
    pub triggers: String,
    /// 说明（`docs/redesign.md` §2.2，附加列）。
    pub description: Option<String>,
    /// **已退役**：定时在 `automations` 表里。这几列（`schedule`、`schedule_status`、`next_run_at`、
    /// `last_error`）只剩启动时的迁移读它们（`repos::automation::migrate_schedules_into_automations`），
    /// 之后一律写空。曾经是定时定义的 JSON（`repos::automation::ScheduleDef`）。
    pub schedule: Option<String>,
    /// 定时的启停：`JobStatus` 的 active / paused / done。只在有定时时有意义。
    pub schedule_status: String,
    /// 调度器唯一找得到的槽位；`0` = 没有下一次。带索引（`matters_next_run`）。
    pub next_run_at: i64,
    /// 触发 / 配置层面的问题（算不出下一槽等）；执行失败记在 `cron_firings` 上。
    pub last_error: Option<String>,
    /// **已退役**：旧 `cron_jobs` 回填已经删除，一律写空。
    pub migrated_from: Option<String>,
    /// 绑定的支线对话（会话 id，`docs/redesign.md` P22，附加列）；`NULL` = 没绑定。一个目标至多一段，
    /// 一段支线至多被一个目标绑（只能从目标这边新开一段来绑，所以天然一对一）。改它不升 `revision`。
    pub chat_session: Option<String>,
    /// 只给 goal：完成标准（`docs/lean.md` §7.2，附加列）；旧行为空。
    pub done_means: Option<String>,
    /// 负责人（`docs/redesign-bots.md` §4，附加列）：某个 bot 的 id；`NULL` / 空 = 用户，存量行都是用户。
    /// 改它不升 `revision`，只由 `set_assignee` 写。
    pub assignee: Option<String>,
    /// 短号（附加列）：全部事项一个序列，新建时取当前最大值加一；`0` = 还没回填（`repos::item::backfill_numbers`）。
    pub number: i64,
    /// 旧的「本次 wait 等的唤醒源」：新代码不再读写。
    pub waiting_wake: Option<String>,
    /// `Vec<ItemLink>` 的 JSON（worker / url / file，附加列）。
    pub links: String,
}

pub const SPEC: TableSpec = TableSpec {
    name: "matters",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "matters" ("id" TEXT NOT NULL, "revision" INTEGER NOT NULL, "kind" TEXT NOT NULL, "title" TEXT NOT NULL, "state" TEXT NOT NULL, "next" TEXT, "waiting_for" TEXT, "due" TEXT, "standard" TEXT, "evidence" TEXT NOT NULL, "created_at" INTEGER NOT NULL, "updated_at" INTEGER NOT NULL, "closed_at" INTEGER NOT NULL, "triggers" TEXT NOT NULL, "description" TEXT, "schedule" TEXT, "schedule_status" TEXT NOT NULL, "next_run_at" INTEGER NOT NULL, "last_error" TEXT, "migrated_from" TEXT, "chat_session" TEXT, "done_means" TEXT, "assignee" TEXT, "number" INTEGER NOT NULL, "waiting_wake" TEXT, "links" TEXT NOT NULL, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("revision", "INTEGER NOT NULL DEFAULT 1"),
    ColumnSpec::new("kind", "TEXT NOT NULL DEFAULT 'goal'"),
    ColumnSpec::new("title", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("state", "TEXT NOT NULL DEFAULT 'active'"),
    ColumnSpec::new("next", "TEXT"),
    ColumnSpec::new("waiting_for", "TEXT"),
    ColumnSpec::new("due", "TEXT"),
    ColumnSpec::new("standard", "TEXT"),
    ColumnSpec::new("evidence", "TEXT NOT NULL DEFAULT '[]'"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("updated_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("closed_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("triggers", "TEXT NOT NULL DEFAULT '[]'"),
    ColumnSpec::new("description", "TEXT"),
    ColumnSpec::new("schedule", "TEXT"),
    ColumnSpec::new("schedule_status", "TEXT NOT NULL DEFAULT 'active'"),
    ColumnSpec::new("next_run_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("last_error", "TEXT"),
    ColumnSpec::new("migrated_from", "TEXT"),
    ColumnSpec::new("chat_session", "TEXT"),
    ColumnSpec::new("done_means", "TEXT"),
    ColumnSpec::new("assignee", "TEXT"),
    ColumnSpec::new("number", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("waiting_wake", "TEXT"),
    ColumnSpec::new("links", "TEXT NOT NULL DEFAULT '[]'"),
];

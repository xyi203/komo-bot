//! `automations`：重复的 automation（`docs/lean.md` §2.2、§6.1）——和 Item 平级的独立一张表。
//!
//! 原来定时存在 `matters` 行的几列上，一个目标至多一个，也没法有不属于任何目标的定时。现在一行
//! 一个 automation：`item_id` 是可选的关联（有就跟着那个事项的状态走——搁置 / 结案 / 不再管就不响），
//! 主动看看、Tidy-up 这类内置项以后也是这里的行。一次性的 automation 不在这里（定时唤醒，
//! `komo.wakes`，在 `durable.db`）。
//!
//! 触发记录仍在 `cron_firings`，键是 `job_id`——从 `matters` 迁过来的行沿用目标 id 当 id，所以历史
//! 不用改键。

use super::{ColumnSpec, TableSpec};

/// 一个重复的 automation。
#[derive(Debug, toasty::Model)]
#[table = "automations"]
pub struct AutomationRow {
    #[key]
    pub id: String,
    /// 给人看的名字（触发起的会话标题）。
    pub name: String,
    /// 关联的事项（`matters.id`）；`NULL` = 不属于任何事项。
    pub item_id: Option<String>,
    /// 定时定义的 JSON（`repos::cron::ScheduleDef`：版本、触发器、提示词 / 命令、模型覆盖、通知规则……）。
    pub def: String,
    /// `JobStatus`：active / paused / done。
    pub status: String,
    /// 调度器唯一找得到的槽位；`0` = 没有下一次。带索引（`automations_next_run`）。
    pub next_run_at: i64,
    /// 触发 / 配置层面的问题（算不出下一槽等）；执行失败记在 `cron_firings` 上。
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// 创建这次 automation 时的幂等请求键；`NULL` = 没有（旧行、内置行、迁移行）。
    pub request_key: Option<String>,
    /// 创建请求的规范化内容哈希；与 `request_key` 成对，用于拦截同键不同内容。
    pub request_hash: Option<String>,
}

pub const SPEC: TableSpec = TableSpec {
    name: "automations",
    ddl: DDL,
    columns: COLUMNS,
};

pub const DDL: &str = r#"CREATE TABLE "automations" ("id" TEXT NOT NULL, "name" TEXT NOT NULL, "item_id" TEXT, "def" TEXT NOT NULL, "status" TEXT NOT NULL, "next_run_at" INTEGER NOT NULL, "last_error" TEXT, "created_at" INTEGER NOT NULL, "updated_at" INTEGER NOT NULL, "request_key" TEXT, "request_hash" TEXT, PRIMARY KEY ("id"))"#;

pub const COLUMNS: &[ColumnSpec] = &[
    ColumnSpec::new("id", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("name", "TEXT NOT NULL DEFAULT ''"),
    ColumnSpec::new("item_id", "TEXT"),
    ColumnSpec::new("def", "TEXT NOT NULL DEFAULT '{}'"),
    ColumnSpec::new("status", "TEXT NOT NULL DEFAULT 'active'"),
    ColumnSpec::new("next_run_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("last_error", "TEXT"),
    ColumnSpec::new("created_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("updated_at", "INTEGER NOT NULL DEFAULT 0"),
    ColumnSpec::new("request_key", "TEXT"),
    ColumnSpec::new("request_hash", "TEXT"),
];

//! /v1/memory：Hindsight 记忆的召回、写入、迁移（docs/lean.md §5）的线上类型。
//!
//! 从 `http.rs` 按职责拆出，纯移动；类型仍经 `protocol::http::*` 重导出，路径不变。

use super::*;

/// `GET /v1/memory-provider`：Hindsight 存着的条目，一页（`docs/lean.md` §9.3）。只读。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemoryQuery {
    /// 按正文筛（提供方自己的子串匹配，不是召回）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemoryList {
    /// 装的是哪家（`hindsight`）；没配记忆服务是 `None`，其余字段都空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 记忆服务的地址（`[memory.hindsight] url`，只读，改要去 config.toml）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 它自带控制台的地址（同一台机器的 9999 端口）：删除与编辑去那里，komo 不重做。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    #[serde(default)]
    pub items: Vec<ProviderMemory>,
    /// 符合条件的总数（不只这一页）。
    #[serde(default)]
    pub total: u64,
    /// 问不通的原因。不当作这次请求失败：内置记忆照常列。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 外部提供方的一条。id 是它自己的（不带 `<提供方>:` 前缀）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ProviderMemory {
    pub id: String,
    pub text: String,
    /// 提供方自己的分类（Hindsight：`world` / `experience` / `observation`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub scope: MemoryScope,
    /// 记下的事发生的时刻。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Option<Timestamp>,
}

/// `POST /v1/memory/recall`：按一句话召回（`docs/lean.md` §5.5）。
///
/// 作用域由调用方会话决定，请求里没有这个字段，多给一个字段就是 400：`session` 与 `run` 要么都给
/// （脚本里的 shell，Gateway 按这个会话的 Agent 定放行哪些作用域）、要么都不给（操作者，查全部）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 操作者按某个 bot 查：只看这个 bot 自己召回得到的作用域（与它在 Run 里 `komo memory recall` 看到的
    /// 一样）。不给 = 操作者看全部作用域。与 `session` / `run` 互斥（在 Run 里 bot 由会话决定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallResponse {
    pub hits: Vec<MemoryRecallHit>,
}

/// 召回的一条。`score` 是 Hindsight 的最终分数；`at` 是它记下的事发生的时刻（服务给了才有）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRecallHit {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub scope: MemoryScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Option<Timestamp>,
}

/// `POST /v1/memory/retain`：交一段话给 Hindsight 记下（`docs/lean.md` §5.4「手动」）。`session` 与 `run`
/// 的规则同 [`MemoryRecallRequest`]；也没有 scope 字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryRetainRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryRetainResponse {
    /// 交给 Hindsight 的幂等键（`document_id`）：同一段话再交一次是覆盖。
    pub key: String,
}

/// `POST /v1/memory/forget`：把 `{bot_dir}/MEMORY.md` 里逐字匹配的一行移到 `memory/archive.md`（`docs/lean.md` §7.9）。
/// 在 Run 里调的（带 `session` 与 `run`）按这个会话的 Agent；终端里的用 `agent`，不给就是默认 Agent。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryForgetRequest {
    pub fact: String,
    /// 改共享记忆（「关于用户」）而不是这个 bot 的。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `POST /v1/memory/edit`：改 bot 的文档（`docs/memory-redesign.md` §5.1）。谁能改什么由 Gateway 按调用会话定（§5.2）；
/// 在 Run 里调的（带 `session` 与 `run`）按这个会话的 bot，终端里用 `agent`，不给就是默认 bot。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEditRequest {
    pub op: MemoryEditOp,
    /// 改共享记忆（「关于用户」）：只有 `add` / `replace` / `apply`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryEditOp {
    /// 加一行到 `MEMORY.md` 顶部。
    Add { text: String },
    /// 逐字匹配的旧行换成新行，旧行进 `memory/archive.md`。
    Replace { old: String, new: String },
    /// 整份写一份主题文档 `memory/<topic>.md`。
    Write { topic: String, text: String },
    /// 整份换掉 `SOUL.md`。
    Soul { text: String },
    /// 几个行操作一次做完，全成或全不成（`komo memory apply`）。
    Apply { ops: Vec<MemoryLineOp> },
}

/// `komo memory apply` 的一行：`{"add": "…"}`、`{"replace": ["原文", "新的一行"]}`、`{"forget": "原文"}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryLineOp {
    Add(String),
    Replace(String, String),
    Forget(String),
}

/// `POST /v1/memory/read`：读 bot 的文档。不给 `topic` 回 `MEMORY.md` 全文与主题列表；`archive` 读 `memory/archive.md`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default)]
    pub archive: bool,
    /// 读共享记忆（「关于用户」）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `POST /v1/agents/tidy-up`：开 / 关一个 Agent 的 Tidy-up（`komo tidy-up set`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct TidyUpSetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub enabled: bool,
    /// 在 Run 里调时的调用方（CLI 读 `KOMO_SESSION` / `KOMO_RUN`）：别的 bot 发起的轮次不能改设置（`docs/redesign-bots.md` §3.3）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub caller: Option<super::orchestrate::CallerIdentity>,
}

/// `POST /v1/memory/migrate`：把 aux.db 里的内置记忆交给 Hindsight（一次性，`docs/lean.md` §5.7）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryMigrateRequest {
    /// 只数一数、不交。
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryMigrateResponse {
    /// 要迁的条数（生效的与候选的，已遗忘 / 被取代 / 归档的不迁）。
    pub total: u64,
    /// 这一次交给 Hindsight 的条数；`dry_run` 时恒为 0。
    pub sent: u64,
    /// 交不过去的条数：失败的留在原处，重跑只补这些（同一个幂等键，已交的是覆盖）。
    pub failed: u64,
    /// 第一条失败的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_error: Option<String>,
}

//! /v1/bots（docs/lean.md §9.7：主页 = bot）的线上类型。
//!
//! 从 `http.rs` 按职责拆出，纯移动；类型仍经 `protocol::http::*` 重导出，路径不变。

use super::*;

/// 列表里一个 bot 的状态：一行状态就读它。`needs_you`：有停住的运行在等你（介入）；`asking`：有 `item comment --ask`
/// 的问题等你回答；`running`：有 Run 在跑；其余 `idle`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BotStatus {
    NeedsYou,
    Asking,
    Running,
    Idle,
}

/// 一个 bot = 一个目录（`bots/<slug>/bot.toml`）。主会话（Home Chat）没有就建，点 bot 就进它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotRow {
    /// Bot 的固定 UUID；路由 `/bots/:id`。
    pub id: String,
    /// 可编辑的显示名字（允许中文与空格）。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// 是配置里的 `default_bot`（`/` 跳到它）。
    pub default: bool,
    /// 在左栏置顶；没设过的只有默认 bot 置顶。旧 Gateway 不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// 模型 alias（每个 bot 必配）。
    pub model: String,
    /// 推理强度覆盖；未设则沿用模型默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 沙箱档位：`full` / `workspace-write` / `read-only`。
    pub sandbox: String,
    /// 主会话。
    pub session: SessionId,
    pub status: BotStatus,
    /// 指向这个 bot 的、还没答复的介入条数。
    pub needs_you: u32,
    /// 这个 bot 提的、还没答复的 `item comment --ask` 条数。
    pub asks: u32,
    /// 主会话此刻有一条 Run 在跑。
    pub running: bool,
    /// 主会话最后一句话，截断过；还没有话是空串。
    pub last_message: String,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub last_message_at: Timestamp,
    /// 下一次 automation 的时刻（一次性的、重复的、主动看看、Tidy-up 里最近的）；没有排上的缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub next_automation_at: Option<Timestamp>,
}

/// `GET /v1/bots`：需要用户的在前（介入、提问），其余按最近活动。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotListResponse {
    pub bots: Vec<BotRow>,
    /// 等你的事的总数（导航里 Bots 上的数字）：各 bot 的介入加提问。
    pub waiting_count: u32,
}

/// `POST /v1/bots`：新建一个 bot（只填名字即可，自动分配 uuid 与英文 slug 目录）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotCreateRequest {
    /// 显示名字（允许中文与空格）。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `full`（默认）/ `workspace-write` / `read-only`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// 从内置模板开始（[`BotTemplate::id`]）：建好后写进模板的 `SOUL.md` 开头，主动看看关掉。没给是空白 bot。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// `PUT /v1/bots/{id}`：改名字、头像、模型、effort、沙箱档位；给了才改，空串 = 回到默认（`name`/`model` 不可为空）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// 在左栏置顶或取消。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// 「别的 bot 怎么看它」一行；空串 = 清掉（回到取 `SOUL.md` 第一句）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// 接受其他 bot 的消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_bot_messages: Option<bool>,
    /// 每天最多发给别的 bot 几条（1–500）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_messages_per_day: Option<u32>,
    /// 它自己单独连的应用，整份名单（配置里的名字）；拿掉的连登录一起删。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_apps: Option<Vec<String>>,
    /// 不给它用的应用，整份名单（配置里的名字）；空数组 = 都能用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps_off: Option<Vec<String>>,
    /// 不给它看的 skill，整份名单；空数组 = 都能用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_off: Option<Vec<String>>,
}

/// bot 设置页读的：一个 bot 的定义与主动看看、Tidy-up 的现状。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotDetail {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub default: bool,
    pub session: SessionId,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub sandbox: String,
    /// 记忆模式：`shared` / `private` / `off`（只读；`off` 的 bot 不能搜 Hindsight）。
    pub memory: String,
    pub tidy_up: bool,
    pub look_around_enabled: bool,
    pub look_around_every: crate::types::agent::LookAroundFrequency,
    pub look_around_weekdays_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_around_focus: Option<String>,
    /// 「别的 bot 怎么看它」（`bot.toml` 的 `card`）；没填缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// 接受其他 bot 的消息（默认开）。
    #[serde(default = "default_accept")]
    pub accept_bot_messages: bool,
    /// 每天最多发给别的 bot 几条（默认 30）。
    #[serde(default = "default_per_day")]
    pub bot_messages_per_day: u32,
    /// 它自己单独连的应用（配置里的名字）。
    #[serde(default)]
    pub own_apps: Vec<String>,
    /// 不给它用的应用（配置里的名字）。
    #[serde(default)]
    pub apps_off: Vec<String>,
    /// 不给它看的 skill。
    #[serde(default)]
    pub skills_off: Vec<String>,
}

fn default_accept() -> bool {
    true
}

fn default_per_day() -> u32 {
    crate::types::agent::DEFAULT_BOT_MESSAGES_PER_DAY
}

/// 一份 bot 文档（或共享文档）此刻的样子（`docs/memory-redesign.md` §10）：
/// `GET /v1/bots/{id}/documents/{path}`、`GET /v1/shared/documents/{path}`。还没有这份时 `revision` 为 0、正文为空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentView {
    pub path: String,
    pub content: String,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// 字节上限（只有 `MEMORY.md` 有：bot 4096、共享 2048）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 文档清单里的一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentSummary {
    pub path: String,
    pub revision: u32,
    pub bytes: u32,
    pub updated_at: String,
    /// 正文第一行非空文字（主题文档的标题），列表上显示。
    pub title: String,
}

/// `GET /v1/bots/{id}/documents`、`GET /v1/shared/documents`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentListResponse {
    pub documents: Vec<DocumentSummary>,
}

/// 修订列表里的一版（新的在前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentRevisionView {
    pub revision: u32,
    /// owner / model / tidy_up / system。
    pub author: String,
    pub reason: String,
    pub bytes: u32,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

/// `GET …/documents/{path}/revisions`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DocumentRevisionsResponse {
    pub revisions: Vec<DocumentRevisionView>,
}

/// `PUT …/documents/{path}`：整份写（`SOUL.md`、`MEMORY.md`、主题；共享的只有 `MEMORY.md`）。
/// `expected` 是开始编辑时的 revision：之后被改过就 409（「它刚改过，看一下再存」），不带就直接覆盖。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentPutRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<u32>,
}

/// `POST …/documents/{path}/restore`：把第 `revision` 版存成新的一版。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentRestoreRequest {
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<u32>,
}

/// `MEMORY.md` 的一次改动（`POST /v1/bots/{id}/memory`、`POST /v1/shared/memory`），回这份 `MEMORY.md` 的 [`DocumentView`]。
/// **不整份覆盖**：删与换走 `memory.edit` 的语义，原行进 `memory/archive.md`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum BotMemoryEdit {
    /// 加一行（标题之后）。
    Add { text: String },
    /// 忘掉一行：`line` 是 `MEMORY.md` 里那一行的原文。
    Forget { line: String },
    /// 换一行：旧行（原文 `line`）进 archive，原位写上 `text`。
    Replace { line: String, text: String },
    /// 撤销回执里的一条（§7）：去掉 `remove`、把 `restore` 放回原位，不进 archive。
    /// `expected` 是回执里这份文档的 revision，之后又改过就 409。
    Revert {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        remove: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        restore: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected: Option<u32>,
    },
}

/// 回执里的一行改动：加（只有 `new`）、忘（只有 `old`）、改（都有）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MemoryLineChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

/// 一轮里一份文档的改动（`docs/memory-redesign.md` §7）。`MEMORY.md` 按行给；`SOUL.md` 与主题给前后全文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct DocumentChange {
    /// `bot` 或 `shared`。
    pub scope: String,
    /// bot UUID；共享的是空串。
    pub bot: String,
    pub path: String,
    /// 这一轮之前的那一版（撤销整份 = 恢复它）与这一轮存下的最后一版（撤销时作期望值）。
    pub from_revision: u32,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<MemoryLineChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// 一轮（一条 Run）的记忆回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunMemoryChanges {
    pub run: String,
    pub documents: Vec<DocumentChange>,
}

/// `GET /v1/sessions/{id}/memory-changes`：这个会话里每一轮改了哪些记忆，按轮的先后。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MemoryChangesResponse {
    pub runs: Vec<RunMemoryChanges>,
}

/// `GET /v1/bots/{id}/activity`：活动面板里归这个 bot 的几块（事项与建议另走 `/v1/matters`、`/v1/suggestions?agent=`）。
/// 归属沿用对话的落话规则：发起它们的会话在这个 bot 名下。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotActivity {
    /// Needs you：这个 bot 提的、还没答复的 `item comment --ask`，最早的在前。
    pub asks: Vec<ItemAsk>,
    /// 等用户点的卡片（确认、邮件、连接应用），最早的在前。
    #[serde(default)]
    pub cards: Vec<Card>,
    /// 停住等你的运行（介入）。
    pub interventions: Vec<InterventionSummary>,
    /// Workers：它派出去的会话，在跑的在前、再按最近。
    pub workers: Vec<TaskSummary>,
    /// Automations：一次性、重复（含主动看看）、Tidy-up；已结束的不列。
    pub automations: Vec<crate::protocol::orchestrate::AutomationSummary>,
    /// 侧栏「已归档（n）」的 n：已归档的支线对话（同 `GET /v1/chats?bot=&archived=true`）加已归档的 worker
    /// （同 `GET /v1/bots/{id}/archived-workers`），两边各按那两个清单的上限截。网页只为这个数不再首屏取两份清单，
    /// 展开时才取。老 Gateway 不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub archived: Option<u32>,
}

/// `GET /v1/bots/{id}/skills`：这个 bot 自己的技能（共用的在 `GET /v1/skills`），按名字排。写和删也回它。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotSkillsResponse {
    pub skills: Vec<BotSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotSkill {
    pub name: String,
    /// 什么时候用，一行。
    pub description: String,
    /// 怎么做：`SKILL.md` 去掉 frontmatter 的正文。
    pub body: String,
}

/// `PUT /v1/bots/{id}/skills/{name}`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotSkillPutRequest {
    pub description: String,
    pub body: String,
    /// 新建：同名的已经有了回 409，不覆盖。
    pub create: bool,
}

/// `GET /v1/bots/{id}/references`：用户给这个 bot 的参考资料，按名字排。上传和删也回它。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotReferencesResponse {
    pub files: Vec<BotReference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotReference {
    pub name: String,
    /// 字节数。
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub size: u64,
}

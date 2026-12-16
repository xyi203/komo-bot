//! 目标与领域的线格式（`docs/goals.md` §4）：`GET/POST /v1/matters`、`GET /v1/matters/{id}`、
//! `POST /v1/matters/{id}/{action}`，以及目标页要的 `GET /v1/matters/{id}/runs`（定时的运行历史）、
//! `POST|DELETE /v1/matters/{id}/chat`（新开一段支线并绑定 / 解除，`docs/redesign.md` P22）。
//!
//! 带 `session` + `run` 的写 = Agent 在 Run 里推进（bash 子进程带着 `KOMO_SESSION` /
//! `KOMO_RUN`）：改承诺的操作要这个 Run 里有用户原话；都不带 = 操作者在终端。只给一个报错，
//! Agent 在 Run 里替用户改用户的东西，凭的只能是用户原话。

use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::cron::{CronFiring, CronJob, FiringStatus, NotifyPolicy, OverlapPolicy};
use crate::protocol::http::{ManualCronRunResponse, MonitorSummary, TaskSummary};
use crate::types::ids::{ItemId, RequestKey, RunId, SessionId};
use crate::types::item::{Item, ItemKind, ItemTrigger, iso_date};
use crate::types::model::{Effort, ModelConfig};

/// Item 评论日志里一条的种类（`docs/lean.md` §7.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// 备注：模型（`komo item note`）或操作者（网页）写的。
    Note,
    /// 向用户提问（`komo item ask`）：一行问题、2–5 个选项、可带推荐项。
    Question,
    /// 用户的答复：`answer_of` 指向那条问题。
    Answer,
    /// worker 交回时写的：标题、状态、最后回复的前 500 字、轮数。
    Report,
}

impl NoteKind {
    /// 句柄的首字母：`n3` / `q2` / `a4` / `r5`。
    pub fn letter(self) -> char {
        match self {
            NoteKind::Note => 'n',
            NoteKind::Question => 'q',
            NoteKind::Answer => 'a',
            NoteKind::Report => 'r',
        }
    }
}

/// Item 评论日志的一条，只追加。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterNote"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemNote {
    /// 句柄：种类首字母 + 这个 Item 里的序号（`q2`）；`komo item answer <item> q2 …` 用它。
    pub id: String,
    pub kind: NoteKind,
    /// `operator` / `agent:<会话 id>` / `task:<worker 短号>`。
    pub author: String,
    pub body: String,
    /// 问题的选项（2–5 个）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub options: Vec<String>,
    /// 问题的推荐项（是 `options` 之一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommend: Option<String>,
    /// 答复所对的问题的句柄。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_of: Option<String>,
    /// 点进去看过程的会话：问题是提问的会话，report 是 worker 的会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
}

/// 展示状态（`docs/lean.md` §7.1）：存储状态不加新值，这里是读出来的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterDisplay"))]
#[serde(rename_all = "snake_case")]
pub enum ItemDisplay {
    /// 进行中的目标，但此刻没有活着的 worker 或 Run 带着它。
    Planned,
    InProgress,
    Waiting,
    /// 等待中，但本次等待的唤醒已经失效且没有在跑的唤醒 Run。
    Stale,
    /// 有未答的问题或关联的未答介入。
    NeedsYou,
    Parked,
    Done,
    /// 放弃（`dropped`）。
    Canceled,
    /// 领域不再管。
    Retired,
}

/// 一个事项读出来的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterStatus"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemStatus {
    pub display: ItemDisplay,
    /// waiting，但挂着的唤醒一个都没有效了（automation 触发或取消了、monitor 结束了、worker 交回了）：
    /// 没有东西会叫醒它（`⚠ 无唤醒`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub no_wake: bool,
    /// 未答的问题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<ItemNote>,
    /// 关联的未答运行时介入（`waiting_by_goal`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intervention: Option<ActivityWaiting>,
}

/// 「等你」清单里的一条：哪个 Item、问了什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAsk"))]
pub struct ItemAsk {
    // 线上与存盘的键不动：代码里叫 `item`，序列化仍是 `matter`。
    #[serde(rename = "matter")]
    pub item: ItemId,
    pub title: String,
    pub question: ItemNote,
}

/// `POST /v1/matters/{id}/note`：加一条备注。操作者（网页、终端）与 Run 里的模型都能写。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterNoteRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemNoteRequest {
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// `POST /v1/matters/{id}/ask`：向用户提问，只能在 Run 里（答复唤醒这个会话）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAskRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAskRequest {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommend: Option<String>,
    /// `--replace q1`：撤掉还没答的 q1，换成这一条。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// `POST /v1/matters/{id}/answer`：答复一个问题。只有人这一侧（网页、终端）能调；带着 `session` / `run`（Run 里）被拒。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAnswerRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAnswerRequest {
    /// 问题的句柄（`q2`）。
    pub question: String,
    /// 选项原文，或者另写的一段话。
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// note / ask / answer 的回话：一句人读的回执，加落下的那一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterNoteReply"))]
pub struct ItemNoteReply {
    pub text: String,
    pub note: ItemNote,
}

/// 一个目标上的定时：配置与运行面（`docs/redesign.md` P8）。`job.id` 就是目标 id。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterSchedule"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemSchedule {
    pub job: CronJob,
    /// 最近一次触发（跳过也算）；没有就是还没响过。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<CronFiring>,
}

/// 设置或修改一个目标的定时：创建目标时随 [`ItemAddRequest::schedule`] 给全，之后用
/// `schedule` 动词，**给出的字段才改**。
///
/// `prompt` 与 `command` 二选一（命令直跑，不经模型）；都不给时到点做的事取目标的说明。
/// 时区与 effort 在请求前校验，并指出支持值。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ScheduleSpec {
    /// 五字段 cron 表达式或 `@at YYYY-MM-DD HH:MM`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// IANA 时区名。新建时必给；之后不给就沿用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// 计划触发前先跑的 shell 命令，退出码 0 才触发；给空串去掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    /// 模型目录里的 alias。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// **完整**模型配置覆盖；给了它就整份用它，`model` 被忽略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub model_config: Option<ModelConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<OverlapPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    /// 触发结果的投递规则。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<NotifyPolicy>,
    /// 暂停 / 恢复：`false` 暂停，`true` 恢复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// `GET /v1/matters`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ItemKind>,
    /// 带上结案的；默认只列未结案的。
    #[serde(default)]
    pub all: bool,
    /// 在 Run 里跑的 CLI 带上自己的会话：`memory = private / off` 的会话被拒（§2）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

/// `GET /v1/matters/{id}` 的 query：只有会话（同 [`ItemListQuery::session`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemShowQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

/// 清单。`today` 是 Gateway 本地时区的今天：超期按它读（[`Item::is_overdue`]），客户端
/// 不拿自己的时区再算一遍。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterListResponse"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemListResponse {
    // 线上与存盘的键不动：代码里叫 `items`，序列化仍是 `matters`。
    #[serde(rename = "matters")]
    pub items: Vec<Item>,
    /// 带定时的目标的定时（`job.id` 对得上 `matters[].id`）；没有定时的目标不在里面。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemSchedule>>"))]
    pub schedules: Vec<ItemSchedule>,
    /// 此刻在等你的目标：目标 id → 问话所在的对话与介入句柄（形状同目标活动的 `waiting`）。没有在等的
    /// 目标不出现；整张表为空时省略这个字段。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, ActivityWaiting>>")
    )]
    pub waiting: std::collections::BTreeMap<String, ActivityWaiting>,
    /// 每个目标读出来的状态（展示状态、`⚠ 无唤醒`、未答的问题），键是目标 id。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, ItemStatus>>")
    )]
    pub status: std::collections::BTreeMap<String, ItemStatus>,
    /// 「等你」清单：全部未答的问题，最早的在前（`docs/lean.md` §7.3）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemAsk>>"))]
    pub asks: Vec<ItemAsk>,
    #[serde(with = "iso_date")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub today: Date,
}

/// 一条事项，以及读它时的今天（同 [`ItemListResponse::today`]）。所有写接口也回它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterDetail"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemDetail {
    // 线上与存盘的键不动：代码里叫 `item`，序列化仍是 `matter`。
    #[serde(rename = "matter")]
    pub item: Item,
    /// 这个目标的定时（没有就不带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ItemSchedule>,
    /// 只在 `run` 动词的回应里带：这次手动触发建出的会话与 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fired: Option<ManualCronRunResponse>,
    /// 目标页要的其余东西（绑定的支线、监听、活动）：只有 `GET /v1/matters/{id}` 带；
    /// 写接口的回应不带（要的话再读一次）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<ItemOverview>,
    /// 读出来的状态；写接口的回应不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    #[serde(with = "iso_date")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub today: Date,
    /// done / drop / retire 的回应带：这条结案的事项还挂着的触发器，提醒操作者去留（不自动删，
    /// §8）。其余操作与没有挂着的时候为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemTrigger>>"))]
    pub still_linked: Vec<ItemTrigger>,
}

/// 目标绑定的支线对话（`docs/redesign.md` P22）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterChat"))]
pub struct ItemChat {
    pub session: SessionId,
    pub title: String,
}

/// 一条在等你的事：问话投在哪段对话里、对应哪条介入（那句话上 `data.handle` 就是它）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ActivityWaiting {
    /// 问话所在的对话（绑定了支线是那段支线，否则主对话）。
    pub chat: SessionId,
    /// 介入的句柄。
    pub handle: String,
}

/// 目标活动里的一条：为这个目标做的一次事——定时触发的运行（含手动触发）、以及带着这个目标的键的
/// 任务（`goal.attach`，或定时运行派出的任务）。最新的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterActivity"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemActivity {
    /// 背后的会话：状态、结局、起止时刻、点进去看过程都用它（同任务清单的一行）。
    pub task: TaskSummary,
    /// 这件事此刻在等你（P16）：有，就是「在等你」，点了去 `waiting.chat` 里那句话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<ActivityWaiting>,
}

/// 目标详情页要的、不属于目标本身的那几块（`GET /v1/matters/{id}`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterOverview"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemOverview {
    /// 绑定的支线对话；没绑定、或那段支线已归档 / 删除时没有（读取时视为未绑定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ItemChat>,
    /// 挂着的监听（`matter.triggers` 里的 monitor 对上登记的那些；登记里已经找不到的不在这里，
    /// 触发器引用仍在 `matter.triggers`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MonitorSummary>>"))]
    pub monitors: Vec<MonitorSummary>,
    /// 活动时间线，最新的在前，最多 [`MATTER_ACTIVITY_LIMIT`] 条；更早的定时触发看运行历史。
    /// 「近况」取第一条，不另存。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemActivity>>"))]
    pub activity: Vec<ItemActivity>,
    /// 评论日志，最新的在后，最多 [`MATTER_NOTES_LIMIT`] 条。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemNote>>"))]
    pub notes: Vec<ItemNote>,
    /// 事项历史：建出、换状态，按先后（`ItemRepo::events`；加历史之前的存量由建出 / 结案时刻补，`derived`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<crate::types::item::ItemEvent>>"))]
    pub events: Vec<crate::types::item::ItemEvent>,
    /// 这件事归哪个 bot（bot id）：有负责人的是负责人，否则看绑的支线、再看最早一条证据所在会话，都没有就是默认 bot。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// 评论、历史里出现的会话各归哪个 bot（会话 id → bot id）：评论作者 `agent:<会话>`、report 的 worker 会话。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, String>>")
    )]
    pub bots: std::collections::BTreeMap<String, String>,
}

/// 详情里带的评论条数上限。
pub const ITEM_NOTES_LIMIT: usize = 50;

/// 详情里带的活动条数上限。
pub const ITEM_ACTIVITY_LIMIT: usize = 20;

/// `POST /v1/matters/{id}/chat`（新开一段支线并绑定）与 `DELETE /v1/matters/{id}/chat`（解除）的回应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterChatResponse"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemChatResponse {
    /// 现在绑定的支线；解除之后没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ItemChat>,
    /// 这一次新开了一段（已经绑着活的支线时不再开，原样返回，`false`）。
    #[serde(default)]
    pub created: bool,
}

/// `GET /v1/matters/{id}/runs` 的 query：翻页用 `before`（上一页的 `next_before`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRunsQuery {
    /// 一页几条；不给 20，上限 100。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 只要计划时间早于它的（RFC 3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Timestamp>,
}

/// 定时触发的一条记录（`cron_firings` 的一行，加上读出来的实际时间与「在等你」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterRun"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemRun {
    /// 计划时间。
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub scheduled_at: Timestamp,
    /// 实际触发的时刻（建出来的会话的创建时刻）；跳过的、没投成的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub fired_at: Option<Timestamp>,
    /// 记录里的状态：`queued` / `ok` / `error` / `waiting` / `skipped`。
    pub status: FiringStatus,
    /// `skipped` 的原因或 `error` 的错误。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 触发时定时的版本。
    pub job_version: u64,
    /// 点进去看过程的句柄：会话与 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 此刻停在等你上（同 [`ItemActivity::waiting`]）；`status` 不会变成 `waiting`，这一格是现读的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<ActivityWaiting>,
}

/// `GET /v1/matters/{id}/runs`：新的在前。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterRunsResponse"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemRunsResponse {
    pub runs: Vec<ItemRun>,
    /// 还有更早的：下一页的 `before`（这一页最后一条的计划时间）；没有更多就缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub next_before: Option<Timestamp>,
}

/// `POST /v1/matters`：新建，`active`。`next` / `due` 只给 goal，`standard` 只给 area。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAddRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAddRequest {
    pub kind: ItemKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(
        default,
        with = "iso_date::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub due: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
    /// 完成标准：怎样算做完。目标必填（`komo item add --done-means`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    /// 说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 同时给它一个定时：要给全（表达式、时区）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

/// `POST /v1/matters/{id}/{action}` 的请求体。各动词只认自己的字段，带了别的报错：
///
/// | action | 字段 |
/// |---|---|
/// | `next` | `next`（必填；空 = 清空下一步） |
/// | `wait` | `waiting_for`（必填）、`wake`（必填：本会话待触发的 automation、活着的 monitor 或未交回的 worker） |
/// | `done` | `force`（还有 worker 带着它时确认）、`checked`（核对说明：Run 里没有用户原话时必填） |
/// | `resume` | `next`（可选） |
/// | `link` / `unlink` | `trigger`（必填：Cron Job 或 monitor） |
/// | `edit` | `title` / `due` / `clear_due`（goal）/ `done_means`（goal）/ `standard`（area；空 = 清空）/ `description`（空 = 清空），至少一样 |
/// | `schedule` | `schedule`（[`ScheduleSpec`]，给出的字段才改；还没有定时时要给全） |
/// | `unschedule` / `run` | 无 |
/// | 其余 | 无 |
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterActionRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemActionRequest {
    /// CLI 知道自己是 `komo goal` 还是 `komo area`：给了就核对，对不上报错（拿领域的 id 跑
    /// `komo goal edit` 不该悄悄改了领域）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    #[serde(
        default,
        with = "iso_date::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub due: Option<Date>,
    /// `--no-due`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub clear_due: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
    /// `edit` 改完成标准（目标；不能清空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    /// 说明；空串清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `wait` 要等的唤醒：本会话待触发的 automation 短号（`a7`）、`monitor:#3f2a`、`worker:#12`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<String>,
    /// `done` 时还有 worker 带着这个 Item：确认仍要完成。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub force: bool,
    /// `done` 的核对说明（`--checked`）：对着完成标准核对了什么。Run 里没有用户原话时必须带，
    /// 记成 Agent 的核对证据（不冒充用户原话）；有原话时可同时带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<String>,
    /// `schedule` 动词的内容。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleSpec>,
    /// `link` / `unlink` 要挂 / 摘的触发器。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ItemTrigger>,
    /// 预期版本（`--revision N`）；不符报版本冲突。不带就按当前版本改（§4）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_add_request_carries_the_due_date_as_iso_text() {
        let request = ItemAddRequest {
            kind: ItemKind::Goal,
            title: "发布观察".into(),
            next: None,
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
            done_means: Some("线上 5xx 低于 0.1%".into()),
            description: None,
            schedule: None,
            session: None,
            run: None,
            request_key: None,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["due"], "2026-11-01");
        assert!(json.get("next").is_none());
        let back: ItemAddRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, request);
        // 只给必填字段也读得出来。
        let action: ItemActionRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(action, ItemActionRequest::default());
        // 挂触发器的请求体与没有触发器的回应：旧客户端读得懂，新字段为空时不出现。
        let link = ItemActionRequest {
            trigger: Some(ItemTrigger::parse_monitor("sess-1:#3f2a").unwrap()),
            ..Default::default()
        };
        let json = serde_json::to_value(&link).unwrap();
        assert_eq!(json["trigger"]["kind"], "monitor");
        assert_eq!(
            serde_json::from_value::<ItemActionRequest>(json).unwrap(),
            link
        );
    }
}

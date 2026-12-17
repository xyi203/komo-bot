//! Item 的线格式（`docs/slim.md` §6、§7）：`GET/POST /v1/matters`、`GET /v1/matters/{id}`、
//! `POST /v1/matters/{id}/{action}`、`POST /v1/matters/{id}/{note|ask|answer}`，以及
//! `POST|DELETE /v1/matters/{id}/chat`（新开一段支线并绑定 / 解除）。路径里的 `matters` 是历史名。
//!
//! 带 `session` + `run` 的写 = Agent 在 Run 里推进（bash 子进程带着 `KOMO_SESSION` /
//! `KOMO_RUN`）：改承诺的操作要这个 Run 里有用户原话；都不带 = 操作者在终端。只给一个报错，
//! Agent 在 Run 里替用户改用户的东西，凭的只能是用户原话。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::cron::{NotifyPolicy, OverlapPolicy};
use crate::protocol::http::TaskSummary;
use crate::protocol::orchestrate::AutomationSummary;
use crate::types::ids::{ItemId, RequestKey, RunId, SessionId};
use crate::types::item::{Item, ItemLink, ItemStatus};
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

/// 一个事项上「等你」的两件事（读出来的，不存）：未答的问题、关联的未答运行时介入。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAttention"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAttention {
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

/// 一个定时的配置（`komo automation create` 重复型登记时造 Cron Job 用）：**给出的字段才改**。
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

/// 清单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterListResponse"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemListResponse {
    // 线上与存盘的键不动：代码里叫 `items`，序列化仍是 `matters`。
    #[serde(rename = "matters")]
    pub items: Vec<Item>,
    /// 此刻在等你的目标：目标 id → 问话所在的对话与介入句柄（形状同目标活动的 `waiting`）。没有在等的
    /// 目标不出现；整张表为空时省略这个字段。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, ActivityWaiting>>")
    )]
    pub waiting: std::collections::BTreeMap<String, ActivityWaiting>,
    /// 每个事项上等你的东西（未答的问题、未答的介入），键是事项 id；没有的不出现。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<std::collections::BTreeMap<String, ItemAttention>>")
    )]
    pub attention: std::collections::BTreeMap<String, ItemAttention>,
    /// 「等你」清单：全部未答的问题，最早的在前。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemAsk>>"))]
    pub asks: Vec<ItemAsk>,
}

/// 一条事项。所有写接口也回它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterDetail"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemDetail {
    // 线上与存盘的键不动：代码里叫 `item`，序列化仍是 `matter`。
    #[serde(rename = "matter")]
    pub item: Item,
    /// 详情页要的其余东西（绑定的支线、活动、评论）：只有 `GET /v1/matters/{id}` 带；
    /// 写接口的回应不带（要的话再读一次）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<ItemOverview>,
    /// 等你的东西；写接口的回应不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<ItemAttention>,
    /// 关联到这个事项的 automation（`automations.item_id`）：定时 / 条件等待归 Automation 管，这里只展示。
    /// 只有 `GET /v1/matters/{id}` 带。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AutomationSummary>>"))]
    pub automations: Vec<AutomationSummary>,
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

/// `POST /v1/matters`：新建。`status` 缺省 `in_progress`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterAddRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAddRequest {
    pub title: String,
    /// 完成标准：怎样算做完（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    /// 说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    /// 负责人：bot id；缺省 = 用户。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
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
/// | `set` | `title` / `description`（空 = 清空）/ `done_means` / `status`，至少一样；`status = waiting` 时 `note` 必填；对已结案项给 `status` 即重开 |
/// | `done` | `force`（还有 worker 带着它时确认）、`checked`（核对说明：Run 里没有用户原话时必填） |
/// | `cancel` | 无 |
/// | `link` | `link`（必填：worker / url / file）、`remove`（摘掉） |
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterActionRequest"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemActionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 说明；空串清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 完成标准（不能清空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ItemStatus>,
    /// `set --status waiting` 的说明（等什么），记成一条评论。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `link` 要挂 / 摘的关联资源。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<ItemLink>,
    /// `link --remove`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub remove: bool,
    /// `done` 时还有 worker 带着这个 Item：确认仍要完成。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub force: bool,
    /// `done` 的核对说明（`--checked`）：对着完成标准核对了什么。Run 里没有用户原话时必须带，
    /// 记成 Agent 的核对证据（不冒充用户原话）；有原话时可同时带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<String>,
    /// 预期版本（`--revision N`）；不符报版本冲突。不带就按当前版本改。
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
    fn requests_round_trip_and_leave_unset_fields_out() {
        let request = ItemAddRequest {
            title: "发布观察".into(),
            done_means: Some("线上 5xx 低于 0.1%".into()),
            description: None,
            status: None,
            assignee: None,
            session: None,
            run: None,
            request_key: None,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert!(json.get("description").is_none());
        let back: ItemAddRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, request);
        let action: ItemActionRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(action, ItemActionRequest::default());
        let link = ItemActionRequest {
            link: Some(ItemLink::Worker {
                handle: "3f2a".into(),
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(&link).unwrap();
        assert_eq!(json["link"]["kind"], "worker");
        assert_eq!(
            serde_json::from_value::<ItemActionRequest>(json).unwrap(),
            link
        );
    }
}

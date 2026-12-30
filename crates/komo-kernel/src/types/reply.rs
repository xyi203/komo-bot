//! 投进对话的一句话的种类与来源（`docs/redesign-product.md` §4.2、§5）。
//!
//! 后台工作（定时、主动看看、整理记忆）的结果都用 `chats::say` 投成一条 `main.reply` entry，事件流里是
//! [`LineReply`](crate::events::LineReply)。这里定义它附带的几格：**种类**（回执、卡片、定时结果）、**来源**
//! （哪个定时、哪次运行、几点），以及回执 / 卡片各自的内容。entry 的 `data` 里同名同形，投影原样读出；
//! 旧 entry 没有这几格，读成 `None`，照普通的一句话显示。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::ids::{RunId, SessionId};

/// 消息种类（§4.2 那张表里后台投进来的三种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ReplyKind {
    /// 回执：一行小字，带「详情 / 撤销」。
    Receipt,
    /// 卡片：问题 / 确认 / 建议。
    Card,
    /// 定时结果：正文上面一行来源小字。
    RoutineResult,
}

impl ReplyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReplyKind::Receipt => "receipt",
            ReplyKind::Card => "card",
            ReplyKind::RoutineResult => "routine_result",
        }
    }
}

/// 这句话来自哪次后台运行。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ReplyFrom {
    /// 内置的是哪一种：`look_around`（主动看看）、`tidy_up`（整理记忆）；用户建的定时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<String>,
    /// 定时的 id（`GET /v1/automations/{id}` 认的那个）；整理记忆没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<String>,
    /// 显示用的名字：定时名、「主动看看」、「整理记忆」。
    pub name: String,
    /// 跑这一次的会话（看不见的对话，点开看过程）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 这一次的时刻：定时是触发槽位，手动 run 与整理是开始跑的时刻。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Option<Timestamp>,
    /// 手动 run（不是到点触发的）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub manual: bool,
}

/// 回执改过的一份文档：撤销就是把它恢复成 `from_revision`，期望它此刻还是 `to_revision`（之后又改过就冲突）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReceiptDocument {
    /// `MEMORY.md`、`memory/archive.md`、`memory/<主题>.md`。
    pub path: String,
    /// 改之前的版本；0 = ���前没有这份文档。
    pub from_revision: u32,
    pub to_revision: u32,
}

/// 回执的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReplyReceipt {
    /// 一次 MEMORY.md 整理：「合并 X、下放 Y、归档 Z」。整理前的那一版留在文档的版本里（`from_revision`）。
    TidyUp {
        bot: String,
        /// 新记下的行（从对话里补的）。
        learned: u32,
        /// 合并 / 改写的行。
        merged: u32,
        /// 下放进主题文档的行。
        filed: u32,
        /// 移进 archive 的行。
        archived: u32,
        documents: Vec<ReceiptDocument>,
    },
    /// 身份说明（`SOUL.md`）在对话之外被改了（用户在网页上编辑）：「改了身份说明」，带对比与撤销
    /// （恢复 `from_revision`，此刻已不是 `to_revision` 就是冲突、不动）。bot 在一轮里自己改的走那一轮的
    /// 记忆回执（`GET /v1/sessions/{id}/memory-changes`），不发这个。
    Soul {
        bot: String,
        /// 谁改的：`owner`（用户在网页或终端里改）。
        by: String,
        documents: Vec<ReceiptDocument>,
    },
}

/// 卡片的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReplyCard {
    /// 主动看看、整理记忆一次运行提的建议（一次最多一张卡，多条合在一张；整理记忆有回执时挂在回执上）。卡里只放 id：标题、为什么、状态现取
    /// `GET /v1/suggestions?all=1`，采纳 / 忽略走 `/v1/suggestions/{id}/accept|dismiss`。
    Suggestions { bot: String, ids: Vec<String> },
}

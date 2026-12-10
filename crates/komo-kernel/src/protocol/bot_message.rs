//! bot 之间发消息（`docs/redesign-bots.md` §3）与事项负责人（§4）的线上类型。
//!
//! 消息存在 durable.db 的 document 里（gateway `service::bot_messages`），落进对话的是输入 / write entry：
//! 提问与交给你唤醒收件方（[`BOT_MESSAGE_ENTRY`]），告知只进它下一轮的上下文，答复唤醒发件方（[`BOT_REPLY_ENTRY`]）。
//! 这两种 entry 起的轮次都算「bot 发起的」：不是用户说的，权限更低（`docs/confirm.md` 的无人值守那张表）。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::orchestrate::CallerIdentity;
use crate::types::ids::RequestKey;

/// 收件方对话里的那条输入：提问 / 交给你（起一轮）、告知（write，不起轮）。
pub const BOT_MESSAGE_ENTRY: &str = "bot.message";
/// 答复回到发件方对话里的那条输入（起一轮）。
pub const BOT_REPLY_ENTRY: &str = "bot.reply";
/// 用户在事项详情里把事项转给某个 bot 时落进它对话的那条输入（用户做的，按有人值守算）。
pub const ITEM_HANDOFF_ENTRY: &str = "item.handoff";
/// 发件方对话里那一行「已问 X：…」（只展示、不进模型；事件流里是不挂 run 的 `LineReply`）。
pub const BOT_SENT_ENTRY: &str = "bot.sent";
/// 负责人是用户时 `assignee` 的写法（请求里；存库是空）。
pub const OWNER: &str = "owner";

/// 一条消息的种类。`reply` 只能回给发来的那个 bot。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum BotMessageKind {
    /// 问一句，等答复：唤醒收件方，答复回来唤醒发问方。
    Question,
    /// 这件事交给你：唤醒收件方；带了事项时负责人改成收件方。
    Handoff,
    /// 告知，不用回：不唤醒，进收件方下一轮的上下文。
    Status,
    /// 答复 question、交回 handoff 的结果。
    Reply,
}

impl BotMessageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BotMessageKind::Question => "question",
            BotMessageKind::Handoff => "handoff",
            BotMessageKind::Status => "status",
            BotMessageKind::Reply => "reply",
        }
    }

    /// 界面与抬头里的说法。
    pub fn label(self) -> &'static str {
        match self {
            BotMessageKind::Question => "提问",
            BotMessageKind::Handoff => "交给你",
            BotMessageKind::Status => "告知",
            BotMessageKind::Reply => "答复",
        }
    }

    pub fn parse(raw: &str) -> Option<BotMessageKind> {
        match raw.trim() {
            "question" => Some(BotMessageKind::Question),
            "handoff" => Some(BotMessageKind::Handoff),
            "status" => Some(BotMessageKind::Status),
            "reply" => Some(BotMessageKind::Reply),
            _ => None,
        }
    }
}

/// `POST /v1/bot-messages`：`komo bot send`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSendRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    /// 收件 bot：名字、id 或 id 前缀。
    pub to: String,
    /// question / handoff / status。
    pub kind: BotMessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
}

/// `POST /v1/bot-messages/{id}/reply`：`komo bot reply`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotReplyRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub body: String,
}

/// 一条消息收到的答复。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotMessageReply {
    pub body: String,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Timestamp,
}

/// 一条 bot 之间的消息（发件方是 bot 的 id，用户转交时是 `owner`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct BotMessageView {
    pub id: String,
    pub kind: BotMessageKind,
    pub from: String,
    pub from_name: String,
    pub to: String,
    pub to_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// 链路里的第几跳（从 1 起；`reply` 不算跳）。
    pub depth: u32,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<BotMessageReply>,
}

/// `GET /v1/bots/{id}/messages` 与 `komo bot inbox`：新的在前。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotMessagesResponse {
    pub messages: Vec<BotMessageView>,
}

/// `komo bot list` 的一行：别的 bot 的名字与「别的 bot 怎么看它」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotPeer {
    pub id: String,
    pub name: String,
    /// `card`；没填时取 `SOUL.md` 第一句，都没有是空串。
    pub card: String,
    /// 接不接受别的 bot 的消息。
    pub accepts: bool,
    /// 是调用方自己。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub me: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotPeersResponse {
    pub bots: Vec<BotPeer>,
}

/// `POST /v1/items/{id}/assignee`：换负责人。`assignee` 是 bot（名字或 id）或 `owner`；转给 bot 会给它发一条带事项的
/// handoff（唤醒它），转给用户不唤醒任何 bot。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemAssignRequest {
    pub assignee: String,
    /// 转给 bot 时附的一句话（handoff 的正文）；不给就只写事项本身。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

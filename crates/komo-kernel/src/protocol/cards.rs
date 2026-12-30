//! 对话里等用户点的卡片与「不用问」的规则（`docs/confirm.md`）：`GET /v1/bots/{id}/activity` 的 `cards`、
//! `POST /v1/cards/{id}`、`GET /v1/permissions`、`DELETE /v1/permissions/{id}`。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::ids::SessionId;

/// 一张还没点的卡片。点过的不在清单里：对话里留下的是答复或一行回执。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Card {
    /// 句柄（`c12`）。
    pub id: String,
    /// 出这张卡片的会话。
    pub session: SessionId,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    pub content: CardContent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardContent {
    /// 要先问的动作：`once` 允许这次，`always` 以后都允许，`no` 不允许。
    Confirm(ConfirmCard),
    /// 一封等用户发的邮件：`once` 发送，`always` 发送并且以后发给这些人不用问，`no` 放弃。
    Mail(MailCard),
    /// 要用的应用没连接：连上之后自动收起，`no` 先不连。
    Connect(ConnectCard),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ConfirmCard {
    /// 一句人话：`推送代码`、`在 Memos 里删除`。
    pub title: String,
    /// 原样的命令或参数。
    pub detail: String,
    /// 在哪个目录里跑（只有命令有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// 「以后都允许」允许的是什么（`git push（~/code/app）`）；没有 = 每次都要问。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct MailCard {
    /// 应用的名字：`Outlook`、`Gmail`。
    pub app: String,
    /// 发件人，改不了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// 密送，只读。
    pub bcc: Vec<String>,
    pub subject: String,
    /// 正文，纯文本，不含引用的原信。
    pub body: String,
    /// 原信会附在正文后面。
    pub quoted: bool,
    /// 附件名。
    pub attachments: Vec<String>,
    /// 正文改不了的原因；没有 = 能改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_locked: Option<String>,
    /// 草稿的第几版：发送时带回，草稿变过就不发，先给用户看新的。
    pub rev: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ConnectCard {
    /// 配置里的名字，`POST /v1/mcp/{server}/oauth/start` 用它。
    pub server: String,
    /// 给人看的名字。
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CardChoice {
    Once,
    Always,
    No,
}

/// `POST /v1/cards/{id}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct CardActRequest {
    pub choice: CardChoice,
    /// 发邮件时必带：用户在卡片里看到、改过的那一份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<MailEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MailEdit {
    /// 卡片上的 `rev`。
    pub rev: u32,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
}

/// 「不用问」里的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PermissionRule {
    pub id: String,
    pub kind: PermissionKind,
    /// 允许的是什么：`git push（~/code/app）`、收件人地址。
    pub label: String,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    Command,
    App,
    Mail,
}

/// `GET /v1/permissions`，也是删掉一条之后的回应。新加的在前。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PermissionsResponse {
    pub rules: Vec<PermissionRule>,
}

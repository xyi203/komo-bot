//! 资料库（`docs/library.md`）的接口类型。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::ids::SessionId;

/// `GET /v1/library` 的 query。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryQuery {
    /// 只看这个 bot 的；没给是全部。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

/// 文件在网页里怎么看。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LibraryPreview {
    /// 网页，放在隔离的框里。
    Page,
    Pdf,
    Image,
    Markdown,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct LibraryFileView {
    pub name: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub size: u64,
    /// 没有就是看不了，只能下载。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<LibraryPreview>,
}

/// 资料库的一条：`file` 与 `url` 恰有一个。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct LibraryItem {
    pub id: String,
    pub bot: String,
    /// bot 现在的名字；没有就是那个 bot 已经删除。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<LibraryFileView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub version: u32,
    pub starred: bool,
    /// 最新一版是从哪段对话来的。
    pub session: SessionId,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub updated_at: Timestamp,
}

/// 星标的在前，再按更新时间从新到旧。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LibraryResponse {
    pub items: Vec<LibraryItem>,
}

/// `PUT /v1/library/{id}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LibraryUpdateRequest {
    pub starred: bool,
}

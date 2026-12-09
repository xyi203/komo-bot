//! 开局（`docs/redesign-product.md` §4.1、§4.2、§10 三期）：新建 bot 时可选的内置模板，与空对话的开场白。
//!
//! | 端点 | 请求体 | 响应体 |
//! |---|---|---|
//! | `GET /v1/bot-templates` | — | [`BotTemplateListResponse`] |
//! | `GET /v1/bots/{id}/greeting` | — | [`BotGreeting`] |

use serde::{Deserialize, Serialize};

/// 一个内置模板：新建 bot 弹窗里「从模板开始」的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotTemplate {
    /// 稳定的英文 id（`POST /v1/bots` 的 `template`）。
    pub id: String,
    /// 显示名字，也是新 bot 名字的默认值。
    pub name: String,
    /// 一句简介（弹��里模板下面那行小字）。
    pub summary: String,
    /// 建好后写进 `SOUL.md` 的开头。
    pub soul: String,
}

/// `GET /v1/bot-templates`：内置模板，次序固定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotTemplateListResponse {
    pub templates: Vec<BotTemplate>,
}

/// `GET /v1/bots/{id}/greeting`：空对话的开场白，按这个 bot 的 `SOUL.md` 生成（一次不带工具的模型请求），
/// 缓存到 `SOUL.md` 变化为止。`SOUL.md` 是空的、或模型没给出能用的结果时 `line` 为空串、`starters` 为空，
/// 客户端退回自己的通用一句。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BotGreeting {
    /// 一句开场。
    pub line: String,
    /// 2–3 条起手：点了只填进输入框，不自动发送。
    pub starters: Vec<String>,
}

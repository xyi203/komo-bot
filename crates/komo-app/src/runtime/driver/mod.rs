//! 由外部 agent 驱动的对话（`docs/acp.md` §6）：Bot 的模型选成 `agy` 这类 agent 时，一轮话整个交给它。
//!
//! 生成任务照旧跑，只是「模型」换成 [`stream`]：它看记录，有新的话就发起一次 [`turn`] 工具调用，调用有了
//! 结果就把 agent 的话说出来，自己不碰网络。agent 的一整轮在工具任务里，所以先记意图再做、重启不重做、
//! 随时能停、进度和卡片都是现成的。
//!
//! | 文件 | 内容 |
//! |---|---|
//! | `stream` | 发起一轮、说出结果 |
//! | `transcript` | 从对话记录算出：接哪个会话、这次要告诉它什么、上一轮的话 |
//! | `turn` | 工具 `agent_turn`：起 agent、说一轮 |
//! | `desk` | 它这一轮里能用的 Komo 工具，走 MCP |

pub mod desk;
mod stream;
mod transcript;
mod turn;

pub(crate) use stream::DrivenStream;
pub(crate) use turn::toolset;

use crate::agent::TURN_TOOL;

/// 结果里 `stop` 的两个值：没起来（什么都没做）、半路断了。别的是 agent 自己给的。
const NOT_STARTED: &str = "not_started";
const INTERRUPTED: &str = "interrupted";

#[cfg(test)]
mod tests;

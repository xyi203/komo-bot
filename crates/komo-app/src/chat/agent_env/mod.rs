//! 一个 conversation 的执行环境：它是谁、用哪个模型、在哪个目录、能用哪些工具（`docs/crate.md` §4）。
//!
//! 对话层（提交受理、`!` 命令）、worker、事项、记忆、自动化都要"按当前配置现解析一个 conversation"，
//! 所以这些放在 `chat` 里、被上层共用；只有 `AgentHooks` 的实现（`runtime::hooks`）留在装配层。
//!
//! | 文件 | 内容 |
//! |---|---|
//! | `resolved` | [`resolve`] / [`Resolved`]：`komo.agent` → `komo.task` → 默认 Agent、模型、工作目录、预算、缓存键 |
//! | `env` | 工具执行环境（`ToolEnv`）：根与挂载、投影、时限、Session 目录上的输出存储 |
//! | `surface` | 能力面（`surface_for`）与工具资源（`tool_resources`） |
//! | `project_files` | 项目规范文件（`AGENTS.md` / `CLAUDE.md`）的查找 |
//! | `secrets` | 能用保险库里的哪些密钥 |
//! | `windows` | provider `/models` 报的上下文窗口缓存 |

pub(crate) mod env;
pub(crate) mod project_files;
mod resolved;
pub mod secrets;
pub(crate) mod surface;
pub mod windows;

pub use resolved::{Resolved, resolve};
pub(crate) use resolved::{alias_of, catalog_model, profile_model};

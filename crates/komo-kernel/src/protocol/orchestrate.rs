//! 编排命令的 HTTP 类型：`komo worker start|send|status`、`komo monitor start`
//! （`docs/lean.md` §2.2、§6.5）。
//!
//! 命令在 Run 里跑时带 [`CallerIdentity`]（来自 shell 的 `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL`）：
//! Gateway 核对 `run` 是那个会话此刻的 Run。身份只防误用，不是安全边界——脚本里的 shell 可以改
//! 环境变量。写请求都带命令行定的请求键，同键重发返回第一次的回话，不产生第二遍效果。

use serde::{Deserialize, Serialize};

use crate::types::ids::{RequestKey, RunId, SessionId};
use crate::types::model::Effort;

/// 谁在调：哪个会话的哪条 Run 里的哪次 shell 调用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerIdentity {
    pub session: SessionId,
    pub run: RunId,
    /// `KOMO_CALL`；只在审计里留着，请求键里的 `--again` 已经把它拼进去了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
}

/// `POST /v1/tasks`：派一个后台 worker。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerStartRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 带着派它的会话此刻的对话起步（不能同时给 `model` / `effort`）。
    #[serde(default)]
    pub fork: bool,
    /// 结果契约：一份 JSON Schema 对象。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<serde_json::Value>,
}

/// `POST /v1/tasks/{handle}/inputs`：给自己派出去的 worker 再说一句。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerSendRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<serde_json::Value>,
}

/// `POST /v1/monitors`：挂一个监听。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorStartRequest {
    pub caller: CallerIdentity,
    pub request_key: RequestKey,
    pub title: String,
    /// 交给 `bash -c` 的脚本。
    pub command: String,
    /// 命令行所在的目录；不给就用会话的工作目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<u64>,
    #[serde(default)]
    pub resume_after_restart: bool,
    /// 只在进程退出时唤醒一次。
    #[serde(default)]
    pub on_exit: bool,
}

/// 一次编排命令的回话：第一行给人读，`handle` 是机读的第二行（`handle=…`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReply {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
}

/// `GET /v1/tasks/{handle}` 的 query：在 Run 里跑的命令带自己的会话，只查自己派出去的；不带是操作者。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerStatusQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

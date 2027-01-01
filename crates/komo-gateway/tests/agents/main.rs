//! 多 Agent：**会话归属、能力面、以及受理时冻结的那一份身份**（`docs/bot.md` §四）。
//!
//! 这一组守着三件事，每一件都是一个"两份事实"的缺口：
//!
//! - **主会话按 Agent 各一份**（`main_session(agent_id)`）：没有归属的入口（TUI / CLI /
//!   `/v1/home-session`）走 `default_agent`，而不是所有人共用一个全局 home session；
//! - **能力面来自 Profile**：系统提示里的指令、交给模型的工具 Schema、以及执行器认不认
//!   这个名字，三者同源——`assistant` 调 `bash` 得到的是"这次运行的工具集里没有它"，
//!   不是"先试一下再说"；
//! - **受理时冻结**（§4.3）：Profile 在 Run 在飞的时候被改过（甚至整台 Gateway 重启过），
//!   那一条 Run 仍然用它自己那一版身份跑完，下一条 Run 才用新的。
//!
//! 共用件在 `komo_gateway::service::test_support::harness`（真数据目录、真 `service::start`、
//! 脚本化模型）。

use std::path::Path;

use komo_gateway::service::test_support::harness::{DEFAULT_BOT_ID, FakeLlm, call_round};
use komo_gateway::service::test_support::write_bot;
use komo_kernel::types::turn::{LlmError, Round, RoundInput, TurnRequest};

mod acp;
mod durable_profile;

// ---------------------------------------------------------------- 配置

pub const ASSISTANT_ID: &str = DEFAULT_BOT_ID;
pub const CODER_ID: &str = "019a0000-0000-7000-8000-000000000002";

/// 两个 Agent 的网关配置与模型目录；bot 定义由 [`write_two_agents`] 写进 `bots/*/bot.toml`。
pub fn two_agents_config() -> String {
    format!(
        r#"
default_bot = "{ASSISTANT_ID}"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[memory]
enabled = false
"#
    )
}

pub fn write_two_agents(home: &Path) {
    write_bot(
        home,
        "assistant",
        ASSISTANT_ID,
        "assistant",
        "main",
        "tools = [\"read\"]\n",
    );
    std::fs::write(
        home.join("bots/assistant/SOUL.md"),
        "你是助手（assistant 那一版身份）：先读，再答。\n",
    )
    .expect("assistant SOUL.md");
    write_bot(
        home,
        "coder",
        CODER_ID,
        "coder",
        "main",
        "tools = [\"read\", \"bash\", \"edit\"]\nworkspace = \"coder-ws\"\n",
    );
    std::fs::write(
        home.join("bots/coder/SOUL.md"),
        "你是编码助手（coder 那一版身份）：可以直接写文件。\n",
    )
    .expect("coder SOUL.md");
}

pub fn gated_config(model: &str) -> String {
    format!(
        r#"
default_bot = "{ASSISTANT_ID}"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "{model}"
api_key_env = "KOMO_LLM_API_KEY"

[memory]
enabled = false
"#
    )
}

pub fn write_gated_bot(home: &Path, soul_text: &str, extra_tool: &str) {
    write_bot(
        home,
        "assistant",
        ASSISTANT_ID,
        "assistant",
        "main",
        &format!("tools = [\"read\", \"bash\", \"{extra_tool}\"]\n"),
    );
    std::fs::write(home.join("bots/assistant/SOUL.md"), soul_text).expect("SOUL.md");
    // mtime 推后 2 秒让热重载稳定识别 bot.toml 的改动。
    let path = home.join("bots/assistant/bot.toml");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    let _ = std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(later)));
}

const FIRST: &str = "第一版身份：你是谁只由这一句说清。";
const SECOND: &str = "第二版身份：这一句在受理之后才写进配置。";

// ---------------------------------------------------------------- 断言助手

/// 提示里带着某个标记的那一次模型请求（一个执行段一次请求，标记够用）。
fn request_of(llm: &FakeLlm, marker: &str) -> TurnRequest {
    llm.requests
        .lock()
        .expect("脚本模型")
        .iter()
        .find(|request| request.system_prompt.contains(marker))
        .cloned()
        .unwrap_or_else(|| panic!("没有哪一次请求的提示里带着 {marker}"))
}

fn tool_names(request: &TurnRequest) -> Vec<String> {
    request.tools.iter().map(|tool| tool.name.clone()).collect()
}

/// 模型被喂回来的一条工具结果（工具结果从轮输入回去）：正文里带着这段文字的那一条。
///
/// 被能力面拦住的调用**没有计划**，所以交回模型的是执行器那句话本身，不是投影出来的
/// `[工具 · 状态 · 耗时]` 抬头。
fn fed_back(llm: &FakeLlm, needle: &str) -> (String, bool) {
    llm.inputs
        .lock()
        .expect("轮输入")
        .iter()
        .find_map(|input| match input {
            RoundInput::ToolResults { results, .. } => results
                .iter()
                .find(|result| result.content.contains(needle))
                .map(|result| (result.content.clone(), result.is_error)),
            RoundInput::First => None,
        })
        .unwrap_or_else(|| panic!("模型没拿到带 `{needle}` 的结果"))
}

/// 一次写文件的 `bash` 调用（路径相对这一段的工作目录）。
fn write_call(round: u32, path: &str) -> Result<Round, LlmError> {
    call_round(
        round,
        "pc-write",
        "bash",
        serde_json::json!({ "command": format!("printf '# 笔记\\n' > {path}") }),
    )
}

// ---------------------------------------------------------------- 各自的会话、指令与工具

// ---------------------------------------------------------------- 在飞的 Run 不受 Profile 改动影响

// ---------------------------------------------------------------- 项目规范同样受理时冻结

// ---------------------------------------------------------------- 重启之后仍然用它自己那一版

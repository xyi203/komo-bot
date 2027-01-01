//! 资源入口（`skill://`、`tool://`、`artifact://`）的端到端验收（`docs/komo_bot.md` §六、§4.7；`skill://` 与
//! `tool://` 随 lean 阶段 6 删过，2026-12-10 照 omp 加回 `read`）。
//!
//! 三条，每一条盯着一件"模型看到的东西":
//!
//! - **本地路径照旧**：`read` 一个 workspace 里的真文件，正文回来，计划里还是普通路径——
//!   兼容性就是"不出现资源语义"；
//! - **`artifact://`**：会话目录 `artifacts/` 里的历史产物（python 工具删除前写下的），
//!   重启 Gateway 前后按同一条 URI 读到的正文一致；
//! - **别的会话的 run**：拿另一个会话的 `run` 拼出来的 URI 读不到——那是会话边界。
//!
//! 共用件在 `komo_gateway::service::test_support::harness`（真数据目录、真 `service::start`、
//! 脚本化模型）。这里断言的是**模型收到了什么**（`FakeLlm` 记下的轮输入）与**账本里写了
//! 什么**（`tool.planned` 的计划、`output.json` 的产物引用）。

use komo_gateway::service::test_support::DEFAULT_BOT_ID;
use komo_gateway::service::test_support::harness::{
    DEFAULT_ENV, FakeLlm, Home, call_round, config_toml, write_home,
};
use komo_gateway::service::test_support::write_bot;
use komo_kernel::types::turn::{LlmError, Round, RoundInput};

// ---------------------------------------------------------------- 配置

/// 返回透传给 `bots/assistant/bot.toml` 的额外配置片段。
fn config(bot_extra: &str) -> String {
    bot_extra.to_owned()
}

/// 一份给 Agent 的工具面。
fn tools(list: &str) -> String {
    format!("tools = [{list}]\n")
}

/// 一个数据目录 + 一份给定的 config.toml。
fn home_with(bot_extra: &str) -> Home {
    home_with_config(bot_extra, "")
}

/// 同上，config.toml 另带一段（比如 `[paths] skill_dirs`）。
fn home_with_config(bot_extra: &str, config_extra: &str) -> Home {
    let home = Home::new();
    write_home(home.path(), &config_toml(config_extra), DEFAULT_ENV);
    write_bot(
        home.path(),
        "assistant",
        DEFAULT_BOT_ID,
        "assistant",
        "main",
        bot_extra,
    );
    home
}

// ---------------------------------------------------------------- 轮脚本

/// 一次 `read`（路径可以是本地路径，也可以是资源 URI）。
fn read_call(n: u32, id: &str, path: &str) -> Result<Round, LlmError> {
    call_round(n, id, "read", serde_json::json!({ "path": path }))
}

// ---------------------------------------------------------------- 断言助手

/// 模型被喂回来的**全部**工具结果，按顺序：正文 + 是不是错误。
///
/// 一次运行里同一个工具可以调多次（`tests/agents` 的 `fed_back` 只按 `needle` 取第一条），
/// 而这里要按顺序看每一条——被 `prepare` 拒绝的调用交回模型的是执行器那句话本身，不是
/// 投影出来的 `[工具 · 状态 · 耗时]` 抬头，所以不能只按抬头找。
fn fed_back(llm: &FakeLlm) -> Vec<(String, bool)> {
    llm.inputs
        .lock()
        .expect("轮输入")
        .iter()
        .flat_map(|input| match input {
            RoundInput::ToolResults { results, .. } => results
                .iter()
                .map(|result| (result.content.clone(), result.is_error))
                .collect::<Vec<_>>(),
            RoundInput::First => Vec::new(),
        })
        .collect()
}

// ---------------------------------------------------------------- 本地路径照旧

// ---------------------------------------------------------------- artifact://

// ---------------------------------------------------------------- 别的会话的 run

mod durable;
mod own;

//! 这一组测试要的那一台 Gateway：共用件在 `komo_gateway::service::test_support::harness`，这里只留 memory
//! 特有的一样——一份配了 `extract_idle = "1s"` 的 config.toml（记忆交给 Hindsight，后端是替身）。

#![allow(dead_code, unused_imports)]

pub use komo_gateway::service::test_support::harness::*;

/// 一份 config.toml：默认 Agent `assistant`，一个主模型，retain 泵 1 秒就算空闲。
pub fn memory_config() -> String {
    r#"
default_agent = "assistant"

[agents.assistant]
[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[models]
default = "main"

[memory]
extract_idle = "1s"
"#
    .to_string()
}

/// 等到会话空闲够了 `extract_idle`（上面的配置写的是 1s），后台才会领它。
pub async fn past_extract_idle() {
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
}

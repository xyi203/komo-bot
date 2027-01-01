//! 一份**校验得过**的内存 [`ConfigSnapshot`](crate::protocol::config::ConfigSnapshot)。
//!
//! 原来住在 `komo-runtime` 的 `config::testing` 里，`komo-agent` 的 skill 测试也要它——
//! 跨 crate 的测试替身按 §13.4 住在这里，只作为 dev-dependency 启用。

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::protocol::config::{ConfigSnapshot, MemoryConfig, PathsConfig, StartOnly};
use crate::types::agent::{AgentConfig, AgentProfile};
use crate::types::digest::ContentHash;
use crate::types::model::{CatalogModel, Effort, ModelCatalog, ModelConfig};

fn model(provider: &str, name: &str, key_env: &str, effort: Option<&str>) -> ModelConfig {
    ModelConfig {
        provider: provider.into(),
        base_url: "https://llm.example.com/v1".into(),
        model: name.into(),
        api_key_env: key_env.into(),
        auth: None,
        effort: effort.map(Effort::new),
        efforts: None,
        timeout_secs: 120,
        context_window: None,
        price: None,
    }
}

/// 一份**校验得过**的内存快照，给各 crate 的测试用。
pub fn snapshot_fixture() -> ConfigSnapshot {
    let home = PathBuf::from("/home/u/.komo");
    let main = model("responses", "chat-a", "KOMO_LLM_API_KEY", Some("medium"));
    let memory_model = model("responses", "memory-a", "KOMO_MEMORY_API_KEY", Some("low"));
    let model_catalog = ModelCatalog {
        entries: BTreeMap::from([
            (
                "chat".into(),
                CatalogModel::Completion {
                    name: "chat".into(),
                    model_provider: Some("openrouter".into()),
                    fallback: None,
                    config: main.clone(),
                },
            ),
            (
                "memory".into(),
                CatalogModel::Completion {
                    name: "memory".into(),
                    model_provider: None,
                    fallback: None,
                    config: memory_model.clone(),
                },
            ),
        ]),
    };
    let mut assistant = AgentProfile::new("assistant");
    assistant.model = "chat".into();
    ConfigSnapshot {
        execution: Default::default(),
        compaction: Default::default(),
        owner: Default::default(),
        start_only: StartOnly {
            data_dir: home.clone(),
            // 与 `komo-runtime` 的 `DEFAULT_LISTEN` 同值；夹具的监听地址没有测试断言它，
            // 改默认值时这里不必跟。
            listen: "127.0.0.1:7777".into(),
            db_path: home.join("state.db"),
            otlp_endpoint: None,
            web_dir: None,
            trusted_hosts: vec![],
            oidc: None,
            google: None,
            easytier: false,
            web_serve: true,
            push: Default::default(),
            telegram: None,
            hindsight: None,
        },
        model_catalog,
        model: main,
        memory: MemoryConfig {
            extract_idle_secs: 600,
        },
        agent: AgentConfig {
            default_bot: "assistant".into(),
            agents: std::collections::BTreeMap::from([("assistant".into(), assistant)]),
        },
        mcp: Default::default(),
        acp: Default::default(),
        paths: PathsConfig {
            sessions_dir: home.join("sessions"),
            skill_dirs: vec![home.join("skills")],
            runtime_dir: home.join("runtime"),
            logs_dir: home.join("logs"),
            workspaces_dir: home.join("workspaces"),
        },
        credentials: BTreeMap::from([
            ("KOMO_LLM_API_KEY".into(), ContentHash::of_str("a")),
            ("KOMO_MEMORY_API_KEY".into(), ContentHash::of_str("b")),
        ]),
        loaded_at: "2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
        sources: vec![],
    }
}

//! 加载路径的端到端测试：真文件、真解析、真校验。

use super::testing::{Fixture, SECRET_VALUE, write};
use super::*;

#[test]
fn a_valid_directory_loads_into_a_snapshot() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();

    assert_eq!(loaded.snapshot.model.model, "chat-a");
    assert_eq!(loaded.snapshot.memory.extract_idle_secs, 600);
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    let chat = loaded.snapshot.model_catalog.get("chat").unwrap();
    assert_eq!(chat.model_provider(), Some("openrouter"));
    assert_eq!(
        chat.completion().unwrap().base_url,
        "https://llm.example.com/v1"
    );
}

#[test]
fn a_model_overrides_its_providers_connection_defaults_as_one_unit() {
    let fixture = Fixture::valid();
    let text = Fixture::config_text("chat-a", "medium").replacen(
        "model_provider = \"openrouter\"\neffort = \"medium\"",
        "model_provider = \"openrouter\"\n\
         base_url = \"https://special.example.com/v1/\"\n\
         api_backend = \"chat_completions\"\n\
         env_key = \"SPECIAL_API_KEY\"\n\
         effort = \"medium\"",
        1,
    );
    write(&fixture.sources().config, &text);
    write(
        &fixture.sources().env,
        &format!("{}SPECIAL_API_KEY=special\n", Fixture::env_text()),
    );

    let loaded = load_config(&fixture.options()).unwrap();
    let chat = loaded.snapshot.model_catalog.completion("chat").unwrap();
    assert_eq!(chat.base_url, "https://special.example.com/v1");
    assert_eq!(chat.provider, "chat_completions");
    assert_eq!(chat.api_key_env, "SPECIAL_API_KEY");
    assert_eq!(loaded.snapshot.model, *chat);
}

#[test]
fn a_completion_alias_resolves_with_its_context_window() {
    let fixture = Fixture::valid();
    let text = Fixture::config_text("chat-a", "medium").replacen(
        "model_provider = \"openrouter\"\neffort = \"medium\"",
        "model_provider = \"openrouter\"\neffort = \"medium\"\ncontext_window = 200000",
        1,
    );
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    let chat = loaded.snapshot.model_catalog.completion("chat").unwrap();
    assert_eq!(chat.context_window, Some(200_000));
    assert_eq!(
        loaded.snapshot.model.context_window,
        Some(200_000),
        "主模型就是解析出来的那份配置，窗口跟着走"
    );
}

/// `[model_providers.codex]` 的例子（docs/komo_bot.md §13.3）：`auth = "chatgpt"`，
/// 没有 `env_key`——那条路的凭证是 ChatGPT 账号 OAuth，不是 `.env` 变量。
fn chatgpt_config_text() -> &'static str {
    r#"
default_bot = "019a0000-0000-7000-8000-000000000001"

[model_providers.codex]
base_url = "https://chatgpt.com/backend-api/codex"
api_backend = "responses"
auth = "chatgpt"

[model.chat]
type = "completion"
model = "gpt-5-codex"
model_provider = "codex"
"#
}

/// `auth = "chatgpt"` 需要凭证文件——没有就在装载阶段整体拒绝并指名该跑的命令。
#[test]
fn auth_chatgpt_without_its_credential_file_refuses_the_whole_load() {
    let fixture = Fixture::valid();
    write(&fixture.sources().config, chatgpt_config_text());

    let error = load_config(&fixture.options()).unwrap_err();
    let ConfigError::Invalid { issues } = &error else {
        panic!("{error:?}")
    };
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].key.as_str(), "model.chat.auth");
    assert!(
        issues[0].message.contains("改用填 API key 的模型服务"),
        "{:?}",
        issues[0]
    );
}

/// 凭证文件在，就不需要 `.env` 里的任何变量；`api_key_env` 解成空串。
#[test]
fn auth_chatgpt_with_its_credential_file_present_needs_no_env_variable() {
    let fixture = Fixture::valid();
    write(&fixture.sources().config, chatgpt_config_text());
    write(
        &fixture.path().join("codex").join("auth.json"),
        r#"{"access_token":"a","refresh_token":"r","account_id":"acct","expires_at":"2099-01-01T00:00:00Z"}"#,
    );

    let loaded = load_config(&fixture.options()).unwrap();
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    let chat = loaded.snapshot.model_catalog.completion("chat").unwrap();
    assert_eq!(chat.auth.as_deref(), Some("chatgpt"));
    assert_eq!(chat.api_key_env, "");
}

#[test]
fn the_default_bot_must_name_a_declared_bot() {
    let fixture = Fixture::valid();
    let text = Fixture::config_text("chat-a", "medium").replace(
        crate::config::testing::TEST_BOT_ID,
        "019a0000-0000-7000-8000-999999999999",
    );
    write(&fixture.sources().config, &text);
    let error = load_config(&fixture.options()).unwrap_err();
    let ConfigError::Invalid { issues } = error else {
        panic!("{error:?}")
    };
    assert_eq!(issues[0].key.as_str(), "default_bot");
}

#[test]
fn paths_default_under_the_data_directory_and_resolve_relative_to_the_config_file() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[paths]\nlogs_dir = \"logs-elsewhere\"\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(
        loaded.snapshot.paths.logs_dir,
        fixture.path().join("logs-elsewhere"),
        "相对路径按配置文件所在目录解析（§12）"
    );
    assert_eq!(
        loaded.snapshot.start_only.db_path,
        fixture.path().join("state.db")
    );
    assert_eq!(
        loaded.snapshot.paths.sessions_dir,
        fixture.path().join("sessions")
    );
}

/// `[memory]` 只剩 retain 泵的节奏：`extract_idle` 有默认值，读得出；看不懂的单位加载失败。老配置里已经没有
/// 意义的键（`model`、`embedding`、`[memory.retrieval]` …）不拦加载。
#[test]
fn the_retain_pacing_has_a_default_and_old_memory_keys_are_ignored() {
    let fixture = Fixture::valid();
    let text = Fixture::config_text("chat-a", "medium");
    let without = text.replace("extract_idle = \"10m\"\n", "");
    write(&fixture.sources().config, &without);
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.memory.extract_idle_secs, 600);

    write(
        &fixture.sources().config,
        &text.replace("extract_idle = \"10m\"\n", "extract_idle = \"30m\"\n"),
    );
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.memory.extract_idle_secs, 1800);

    let old = text.replace(
        "extract_idle = \"10m\"\n",
        "enabled = true\nmodel = \"memory\"\nembedding = \"embedding\"\nmax_observations = 3\n\n[memory.retrieval]\nmode = \"hybrid\"\n",
    );
    write(&fixture.sources().config, &old);
    assert!(load_config(&fixture.options()).is_ok(), "老配置照样加载");

    write(
        &fixture.sources().config,
        &text.replace("extract_idle = \"10m\"\n", "extract_idle = \"soon\"\n"),
    );
    assert!(matches!(
        load_config(&fixture.options()),
        Err(ConfigError::Parse { .. })
    ));
}

/// `policy.toml` 已经退役（§7）：还在就报一句警告，配置照常装上，规则一条都不读——
/// 连写坏了的旧文件也不让加载失败。
#[test]
fn a_leftover_policy_toml_is_reported_not_read() {
    let fixture = Fixture::valid();
    let quiet = load_config(&fixture.options()).unwrap();
    assert!(
        quiet
            .issues
            .iter()
            .all(|issue| issue.key.as_str() != "policy.toml"),
        "{:?}",
        quiet.issues
    );

    write(
        &fixture.path().join("policy.toml"),
        "mode = \"aut\"\n[[rules\n",
    );
    let loaded = load_config(&fixture.options()).unwrap();
    let issue = loaded
        .issues
        .iter()
        .find(|issue| issue.key.as_str() == "policy.toml")
        .expect("报出来了");
    assert_eq!(
        issue.severity,
        komo_kernel::protocol::config::IssueSeverity::Warning
    );
    assert!(issue.message.contains("已不再使用"), "{}", issue.message);
    assert!(issue.message.contains("可以删掉"), "{}", issue.message);

    // 热重载的报告带着同一句，而且这个文件的改动不算配置变化。
    let holder = fixture.holder();
    assert!(!holder.changed_since());
    write(&fixture.path().join("policy.toml"), "default = \"allow\"\n");
    assert!(!holder.changed_since(), "热重载不再看 policy.toml");
    let report = holder.reload().unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|issue| issue.key.as_str() == "policy.toml"),
        "{:?}",
        report.warnings
    );
}

#[test]
fn a_bad_effort_refuses_the_whole_load_and_points_at_the_key() {
    let fixture = Fixture::valid();
    write(
        &fixture.sources().config,
        &Fixture::config_text("chat-a", "ultra"),
    );
    let error = load_config(&fixture.options()).unwrap_err();
    let issues = error.issues();
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].key.as_str(), "model.chat.effort");
    assert!(issues[0].message.contains("ultra"), "{:?}", issues[0]);
}

#[test]
fn a_missing_credential_variable_is_a_warning_so_the_gateway_can_start() {
    let fixture = Fixture::valid();
    write(
        &fixture.sources().env,
        "FEISHU_APP_ID=cli_x\nFEISHU_APP_SECRET=y\n",
    );
    let loaded = load_config(&fixture.options()).unwrap();
    assert!(
        loaded
            .issues
            .iter()
            .all(|i| i.severity == IssueSeverity::Warning)
    );
    let keys: Vec<&str> = loaded.issues.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(
        keys,
        vec!["model.chat.api_key_env", "model.memory.api_key_env"]
    );
}

/// 正在用的密钥被删掉：重载拒绝，旧快照与旧凭证原样保留；补回来就能装上。
#[test]
fn a_reload_that_loses_a_credential_in_use_keeps_the_old_snapshot() {
    let fixture = Fixture::valid();
    let holder = fixture.holder();
    write(&fixture.sources().env, "");
    let error = holder.reload().unwrap_err();
    assert_eq!(error.issues()[0].key.as_str(), "model.chat.api_key_env");
    assert!(
        holder
            .current()
            .credentials
            .contains_key("KOMO_LLM_API_KEY")
    );

    write(&fixture.sources().env, &Fixture::env_text());
    holder.reload().unwrap();
}

/// 从没填过密钥的，别的改动照样能装上。
#[test]
fn a_reload_without_any_credential_yet_is_accepted() {
    let fixture = Fixture::valid();
    write(&fixture.sources().env, "");
    let holder = fixture.holder();
    write(
        &fixture.sources().config,
        &Fixture::config_text("chat-b", "medium"),
    );
    holder.reload().unwrap();
    assert_eq!(holder.current().model.model, "chat-b");
}

/// 不认识的键**不让加载失败**，但每一个都作为警告列出来（§3）：升级前后多一个、少一个键
/// 是常态，为此整份配置装不上代价太大；可拼错的键也不能悄悄消失。
#[test]
fn an_unknown_key_is_a_warning_naming_the_key() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[model_typo]\nprovider = \"x\"\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).expect("未知键不挡加载");
    let unknown: Vec<&ConfigIssue> = loaded
        .issues
        .iter()
        .filter(|issue| issue.key.as_str() == "model_typo")
        .collect();
    assert_eq!(unknown.len(), 1, "{:?}", loaded.issues);
    assert_eq!(unknown[0].severity, IssueSeverity::Warning);
}

/// 表里面的未知键报**完整路径**：`default_agent` 写在 `[agents.x]` 之后会被 TOML 收进那张
/// 表，警告要能指出它落在了哪里。
#[test]
fn an_unknown_key_inside_a_table_is_reported_with_its_full_path() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[gateway]\nlisten_typo = \"127.0.0.1:1\"\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).expect("未知键不挡加载");
    assert!(
        loaded
            .issues
            .iter()
            .any(|issue| issue.key.as_str() == "gateway.listen_typo"
                && issue.severity == IssueSeverity::Warning),
        "{:?}",
        loaded.issues
    );
}

/// Router 删除后 `router_model` 与 `[execution] stall_*` 不再认识：旧配置里留着它们照常加载，
/// 只是各一条"不认识这个键，已忽略"的警告（配置校验会列出来）。
#[test]
fn keys_retired_with_the_router_still_load_with_a_warning() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\nstall_model_secs = 450\nstall_tool_secs = 1200\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).expect("退役的键不挡加载");
    for key in ["execution.stall_model_secs", "execution.stall_tool_secs"] {
        assert!(
            loaded
                .issues
                .iter()
                .any(|issue| issue.key.as_str() == key && issue.severity == IssueSeverity::Warning),
            "{key}：{:?}",
            loaded.issues
        );
    }
}

/// 聊天渠道删除后（P17）`[channels.*]` 整段退役：旧配置里留着它们照常加载，里面每个键各一条
/// "不认识这个键，已忽略"的警告（配置校验会列出来），值一个都不读，`.env` 里的渠道凭证
/// 也不再被引用。
#[test]
fn keys_retired_with_the_chat_channels_still_load_with_a_warning() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[channels.feishu]\nenabled = true\nallow_from = [\"ou_operator\"]\nallow_tenant = true\n\
         home_chat = \"oc_home\"\ngroups = [\"oc_x\"]\n\
         [channels.telegram]\nenabled = true\nallow_from = [123456789]\nhome_chat = 123456789\n\
         [channels.discord]\nenabled = true\n[channels.discord.plugin]\ncommand = \"/opt/komo-channel-discord\"\n",
    );
    write(&fixture.sources().config, &text);
    write(
        &fixture.sources().env,
        &format!(
            "{}FEISHU_APP_ID=cli_x\nFEISHU_APP_SECRET=s\nTELEGRAM_BOT_TOKEN=t\n",
            Fixture::env_text()
        ),
    );

    let loaded = load_config(&fixture.options()).expect("退役的键不挡加载");
    for key in [
        "channels.feishu.enabled",
        "channels.feishu.allow_from",
        "channels.feishu.allow_tenant",
        "channels.feishu.home_chat",
        "channels.feishu.groups",
        "channels.telegram.enabled",
        "channels.telegram.allow_from",
        "channels.telegram.home_chat",
        "channels.discord.enabled",
        "channels.discord.plugin",
    ] {
        assert!(
            loaded
                .issues
                .iter()
                .any(|issue| issue.key.as_str() == key && issue.severity == IssueSeverity::Warning),
            "{key}：{:?}",
            loaded.issues
        );
    }
    assert!(
        loaded
            .issues
            .iter()
            .all(|issue| issue.severity == IssueSeverity::Warning),
        "{:?}",
        loaded.issues
    );
    assert!(
        loaded
            .snapshot
            .credentials
            .keys()
            .all(|name| !name.contains("FEISHU") && !name.contains("TELEGRAM")),
        "渠道凭证不再被引用：{:?}",
        loaded.snapshot.credentials.keys().collect::<Vec<_>>()
    );
}

/// 键认识、值的类型不对仍然是解析错误：那种情况没有"忽略"这个安全的解释。
#[test]
fn a_known_key_with_the_wrong_type_still_refuses_the_load() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\nmodel_result_bytes = \"很多\"\n");
    write(&fixture.sources().config, &text);

    let error = load_config(&fixture.options()).unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error:?}");
}

#[test]
fn worker_retention_defaults_to_three_days_and_is_read_from_execution() {
    let fixture = Fixture::valid();
    write(
        &fixture.sources().config,
        &Fixture::config_text("chat-a", "medium"),
    );
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.worker_retention_days, 3);

    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\nworker_retention_days = 0\n");
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.worker_retention_days, 0);
}

#[test]
fn a_fallback_model_must_be_another_configured_alias() {
    let fixture = Fixture::valid();
    let text = Fixture::config_text("chat-a", "medium");
    let alias = text
        .split("[model.")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .unwrap()
        .to_owned();
    for (fallback, expected) in [("nope", "没有 [model.nope]"), (&alias, "不能是它自己")] {
        let header = format!("[model.{alias}]\n");
        let text = text.replace(&header, &format!("{header}fallback = \"{fallback}\"\n"));
        write(&fixture.sources().config, &text);
        let error = load_config(&fixture.options()).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn the_script_timeout_caps_default_to_ten_minutes_and_two_hours_and_are_read_from_execution() {
    let fixture = Fixture::valid();
    write(
        &fixture.sources().config,
        &Fixture::config_text("chat-a", "medium"),
    );
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.script_timeout_max_secs, 600);
    assert_eq!(
        loaded.snapshot.execution.worker_script_timeout_max_secs,
        7200
    );

    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[execution]\nscript_timeout_max_secs = 300\nworker_script_timeout_max_secs = 3600\n",
    );
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.script_timeout_max_secs, 300);
    assert_eq!(
        loaded.snapshot.execution.worker_script_timeout_max_secs,
        3600
    );

    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\nscript_timeout_max_secs = 0\n");
    write(&fixture.sources().config, &text);
    // 0 是 error 级问题：整份配置被拒，不会装进快照。
    let error = load_config(&fixture.options()).unwrap_err();
    assert!(
        error
            .issues()
            .iter()
            .any(|issue| issue.key.as_str() == "execution.script_timeout_max_secs"),
        "{error:?}"
    );
}

#[test]
fn the_call_timeout_is_read_from_the_execution_section() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\ncall_timeout_secs = 600\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.call_timeout_secs, 600);
    assert!(
        loaded
            .issues
            .iter()
            .all(|issue| !issue.key.as_str().starts_with("execution")),
        "{:?}",
        loaded.issues
    );
}

#[test]
fn the_decay_keys_default_when_the_execution_section_omits_them() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    let execution = &loaded.snapshot.execution;
    assert_eq!(
        (
            execution.decay_threshold_bytes,
            execution.decay_full_sends,
            execution.decay_head_bytes,
            execution.decay_tail_bytes,
        ),
        (4096, 2, 2048, 1536)
    );
    let decay = execution.projection().decay.expect("默认开着衰减");
    assert_eq!(decay.threshold_bytes, 4096);
}

#[test]
fn a_zero_decay_threshold_turns_decay_off() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\ndecay_threshold_bytes = 0\ndecay_head_bytes = 9000\n");
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.execution.projection().decay, None);
}

#[test]
fn decay_excerpts_that_do_not_fit_under_the_threshold_refuse_the_load() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\ndecay_head_bytes = 3000\ndecay_tail_bytes = 1096\n");
    write(&fixture.sources().config, &text);

    let error = load_config(&fixture.options()).unwrap_err();
    let keys: Vec<&str> = error.issues().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, vec!["execution.decay_head_bytes"]);
}

#[test]
fn zero_full_sends_refuses_the_load() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[execution]\ndecay_full_sends = 0\n");
    write(&fixture.sources().config, &text);

    let error = load_config(&fixture.options()).unwrap_err();
    let keys: Vec<&str> = error.issues().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, vec!["execution.decay_full_sends"]);
}

#[test]
fn compaction_is_on_by_default_and_its_keys_map_onto_the_threshold() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    let compaction = &loaded.snapshot.compaction;
    assert!(compaction.enabled, "默认开");
    assert_eq!(compaction.idle_secs, 300);
    assert_eq!(compaction.idle_context_tokens, 100_000);
    assert_eq!(compaction.keep_recent_tokens, 20_000);
    assert_eq!(compaction.memo_token_estimate, 1_000);
    assert_eq!(compaction.max_context_tokens, 150_000);
    assert_eq!(compaction.window_ratio, 0.85, "窗口保护默认 85%");

    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[compaction]\nenabled = false\nidle_secs = 0\nidle_context_tokens = 90000\nwindow_ratio = 0.9\nmax_context_tokens = 200000\n",
    );
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    assert!(!loaded.snapshot.compaction.enabled);
    assert_eq!(loaded.snapshot.compaction.idle_secs, 0);
    assert_eq!(loaded.snapshot.compaction.idle_context_tokens, 90_000);
    assert_eq!(loaded.snapshot.compaction.max_context_tokens, 200_000);
    assert_eq!(
        loaded.snapshot.compaction.threshold(Some(1_000_000)),
        200_000
    );
    assert_eq!(loaded.snapshot.compaction.threshold(Some(100_000)), 90_000);
    assert_eq!(loaded.snapshot.compaction.threshold(None), 200_000);
}

#[test]
fn nonsensical_compaction_numbers_refuse_the_load() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[compaction]\nwindow_ratio = 1.5\nkeep_recent_tokens = 0\nmax_context_tokens = 0\n",
    );
    write(&fixture.sources().config, &text);

    let error = load_config(&fixture.options()).unwrap_err();
    let keys: Vec<&str> = error.issues().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            "compaction.keep_recent_tokens",
            "compaction.max_context_tokens",
            "compaction.window_ratio",
        ]
    );
}

#[test]
fn a_config_without_a_model_section_says_which_key_is_missing() {
    let fixture = Fixture::valid();
    write(&fixture.sources().config, "[memory]\nenabled = false\n");
    let error = load_config(&fixture.options()).unwrap_err();
    let ConfigError::Missing { key, .. } = &error else {
        panic!("{error:?}")
    };
    assert_eq!(key.as_str(), "model");
}

/// §3：重载日志「只出键名，凭证更不带」。这条断言把它钉在**所有**对外结构上。
#[test]
fn an_env_value_never_reaches_a_snapshot_a_diff_or_a_report() {
    let fixture = Fixture::valid();
    let holder = fixture.holder();
    let before = holder.current();

    // 换一个凭证值 + 换一个模型名，然后重载。
    write(
        &fixture.sources().env,
        &Fixture::env_text().replace(SECRET_VALUE, "sk-rotated-9999"),
    );
    write(
        &fixture.sources().config,
        &Fixture::config_text("chat-b", "medium"),
    );
    let report = holder.reload().unwrap();
    let after = holder.current();

    // 凭证换了是看得见的——以**键名**的形式。
    assert!(
        report
            .changed
            .iter()
            .any(|k| k.as_str() == "credentials.KOMO_LLM_API_KEY"),
        "{report:?}"
    );

    let surfaces = [
        format!("{before:?}"),
        format!("{after:?}"),
        format!("{report:?}"),
        report.summary(),
        format!("{:?}", before.diff(&after)),
        format!("{:?}", holder.secrets()),
        format!("{holder:?}"),
        serde_json::to_string(&*after).unwrap(),
    ];
    for surface in surfaces {
        assert!(!surface.contains(SECRET_VALUE), "泄漏了旧凭证：{surface}");
        assert!(
            !surface.contains("sk-rotated-9999"),
            "泄漏了新凭证：{surface}"
        );
    }
    // 但值本身当然还拿得到——它只住在 Secrets 里。
    assert_eq!(
        holder.secrets().get("KOMO_LLM_API_KEY"),
        Some("sk-rotated-9999")
    );
}

#[test]
fn the_snapshot_records_the_source_files_it_was_built_from() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    let paths: Vec<_> = loaded
        .snapshot
        .sources
        .iter()
        .map(|s| s.path.clone())
        .collect();
    assert!(paths.contains(&fixture.sources().config));
    assert!(paths.contains(&fixture.sources().env));
}

#[test]
fn a_warning_rides_along_with_a_config_that_still_loads() {
    let fixture = Fixture::valid();
    // `read_only` 写了白名单之外的工具是笔误：警告，配置照常装上。
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[mcp.servers.gh]\ncommand = \"gh-mcp\"\ntools = [\"search\"]\nread_only = [\"delete\"]\n",
    );
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.issues.len(), 1, "{:?}", loaded.issues);
    assert_eq!(loaded.issues[0].key.as_str(), "mcp.servers.gh.read_only");
    assert_eq!(
        loaded.issues[0].severity,
        komo_kernel::protocol::config::IssueSeverity::Warning
    );
}

#[test]
fn a_private_agent_loads_from_the_file_and_an_empty_tool_list_stays_empty() {
    let fixture = Fixture::valid();
    let helper_id = "019a0000-0000-7000-8000-000000000002";
    write(
        &fixture.path().join("bots/helper/bot.toml"),
        &format!(
            "id = \"{helper_id}\"\n\
             name = \"helper\"\n\
             model = \"chat\"\n\
             tools = []\n\
             memory = \"private\"\n\
             project_files = false\n"
        ),
    );

    let loaded = load_config(&fixture.options()).unwrap();
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    let helper = loaded.snapshot.agent.get(helper_id).unwrap();
    assert_eq!(helper.dir_name, "helper");
    assert_eq!(helper.tools, Some(Vec::new()));
    assert_eq!(helper.memory, komo_kernel::types::MemoryMode::Private);
    assert!(!helper.project_files);
    let assistant = loaded
        .snapshot
        .agent
        .get(crate::config::testing::TEST_BOT_ID)
        .unwrap();
    assert_eq!(assistant.memory, komo_kernel::types::MemoryMode::Shared);
    assert!(assistant.project_files, "不写就是照常加载项目文件");
    assert_eq!(assistant.sandbox, komo_kernel::types::SandboxMode::Full);
}

#[test]
fn agent_sandbox_modes_parse_and_reject_unknown_values() {
    use komo_kernel::types::SandboxMode;

    let fixture = Fixture::valid();
    let coder_id = "019a0000-0000-7000-8000-000000000002";
    let scout_id = "019a0000-0000-7000-8000-000000000003";
    write(
        &fixture.path().join("bots/coder/bot.toml"),
        &format!(
            "id = \"{coder_id}\"\nname = \"coder\"\nmodel = \"chat\"\nsandbox = \"workspace-write\"\n"
        ),
    );
    write(
        &fixture.path().join("bots/scout/bot.toml"),
        &format!(
            "id = \"{scout_id}\"\nname = \"scout\"\nmodel = \"chat\"\nsandbox = \"read-only\"\n"
        ),
    );

    let loaded = load_config(&fixture.options()).unwrap();
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    assert_eq!(
        loaded
            .snapshot
            .agent
            .get(crate::config::testing::TEST_BOT_ID)
            .unwrap()
            .sandbox,
        SandboxMode::Full
    );
    assert_eq!(
        loaded.snapshot.agent.get(coder_id).unwrap().sandbox,
        SandboxMode::WorkspaceWrite
    );
    assert_eq!(
        loaded.snapshot.agent.get(scout_id).unwrap().sandbox,
        SandboxMode::ReadOnly
    );

    write(
        &Fixture::bot_toml_path(fixture.path()),
        &format!("{}\nsandbox = \"none\"\n", Fixture::bot_toml_text()),
    );
    assert!(load_config(&fixture.options()).is_err());
}

// ---------------------------------------------------------------- [mcp]（docs/mcp.md）

#[test]
fn mcp_servers_load_into_the_start_only_keys() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        r#"
[mcp.servers.gh]
command = "npx"
args = ["-y", "server-github"]
env = ["GITHUB_TOKEN"]
read_only = ["search"]

[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
bearer_token_env = "DOCS_TOKEN"
tools = ["lookup"]
"#,
    );
    write(&fixture.sources().config, &text);

    let loaded = load_config(&fixture.options()).unwrap();
    let mcp = &loaded.snapshot.mcp;
    assert_eq!(
        mcp["gh"].transport,
        komo_kernel::protocol::config::McpTransport::Stdio {
            command: "npx".into(),
            args: vec!["-y".into(), "server-github".into()],
            env: vec!["GITHUB_TOKEN".into()],
        }
    );
    assert_eq!(mcp["gh"].read_only, vec!["search".to_string()]);
    assert_eq!(mcp["docs"].tools, Some(vec!["lookup".to_string()]));
}

#[test]
fn an_oauth_mcp_server_loads_and_refuses_a_bearer_token_beside_it() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[mcp.servers.devops]\nurl = \"https://mcp.example.com/mcp\"\noauth = true\n");
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(
        loaded.snapshot.mcp["devops"].transport,
        komo_kernel::protocol::config::McpTransport::Http {
            url: "https://mcp.example.com/mcp".into(),
            bearer_token_env: None,
            oauth: true,
            oauth_client: None,
            oauth_scopes: vec![],
        }
    );

    text.push_str("bearer_token_env = \"T\"\n");
    write(&fixture.sources().config, &text);
    let error = load_config(&fixture.options()).unwrap_err();
    assert!(error.to_string().contains("只能写一个"), "{error}");
}

#[test]
fn a_registered_oauth_client_loads_and_needs_oauth_and_an_id() {
    let fixture = Fixture::valid();
    let base = Fixture::config_text("chat-a", "medium");
    let server = "\n[mcp.servers.gmail]\nurl = \"https://mcp.example.com/mcp\"\n";
    let load = |keys: &str| {
        write(&fixture.sources().config, &format!("{base}{server}{keys}"));
        load_config(&fixture.options())
    };

    let loaded = load(
        "oauth = true\noauth_client_id = \"app\"\noauth_client_secret_env = \"APP_SECRET\"\n\
         oauth_scopes = [\"mail.read\"]\n",
    )
    .unwrap();
    assert_eq!(
        loaded.snapshot.mcp["gmail"].transport,
        komo_kernel::protocol::config::McpTransport::Http {
            url: "https://mcp.example.com/mcp".into(),
            bearer_token_env: None,
            oauth: true,
            oauth_client: Some(komo_kernel::protocol::config::McpOauthClient {
                id: "app".into(),
                secret_env: Some("APP_SECRET".into()),
            }),
            oauth_scopes: vec!["mail.read".into()],
        }
    );

    let error = load("oauth_client_id = \"app\"\n").unwrap_err();
    assert!(error.to_string().contains("oauth = true"), "{error}");
    let error = load("oauth = true\noauth_client_secret_env = \"APP_SECRET\"\n").unwrap_err();
    assert!(error.to_string().contains("oauth_client_id"), "{error}");
}

#[test]
fn the_builtin_outlook_server_needs_only_a_client_id() {
    use komo_kernel::protocol::config::{McpOauthClient, McpTransport};
    let fixture = Fixture::valid();
    let base = Fixture::config_text("chat-a", "medium");
    let load = |keys: &str| {
        let text = format!("{base}\n[mcp.servers.outlook]\nbuiltin = \"outlook\"\n{keys}");
        write(&fixture.sources().config, &text);
        load_config(&fixture.options())
    };

    let loaded = load("oauth_client_id = \"app\"\n").unwrap();
    assert_eq!(
        loaded.snapshot.mcp["outlook"].transport,
        McpTransport::Outlook {
            client: McpOauthClient {
                id: "app".into(),
                secret_env: None,
            },
            tenant: "consumers".into(),
        }
    );

    for (keys, reason) in [
        ("", "oauth_client_id"),
        (
            "oauth_client_id = \"app\"\nurl = \"https://x\"\n",
            "command / url",
        ),
        ("oauth_client_id = \"app\"\nargs = [\"x\"]\n", "args"),
    ] {
        let error = load(keys).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn mcp_exposure_defaults_to_codemode_and_loads_overrides() {
    use komo_kernel::protocol::config::McpExposure;
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(
        "\n[mcp.servers.devops]\nurl = \"https://mcp.example.com/mcp\"\n\
         description = \"  发布与配置  \"\n\
         tool_exposure = { issue_get = \"direct\", \"delete_*\" = \"hidden\" }\n",
    );
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    let server = &loaded.snapshot.mcp["devops"];
    assert_eq!(server.exposure, McpExposure::Codemode);
    assert_eq!(server.description.as_deref(), Some("发布与配置"));
    assert_eq!(server.exposure_of("issue_get"), McpExposure::Direct);
    assert_eq!(server.exposure_of("delete_app"), McpExposure::Hidden);
    assert_eq!(server.exposure_of("issue_list"), McpExposure::Codemode);

    text.push_str("exposure = \"deferred\"\n");
    write(&fixture.sources().config, &text);
    assert!(load_config(&fixture.options()).is_err());
}

#[test]
fn an_mcp_server_needs_exactly_one_of_command_and_url() {
    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[mcp.servers.x]\ncommand = \"a\"\nurl = \"http://b\"\n");
    write(&fixture.sources().config, &text);
    let error = load_config(&fixture.options()).unwrap_err();
    assert!(error.to_string().contains("[mcp.servers.x]"), "{error}");
}

fn with_telemetry(fixture: &Fixture, body: &str) {
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str(body);
    write(&fixture.sources().config, &text);
}

#[test]
fn telemetry_is_off_unless_an_endpoint_is_written() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.start_only.otlp_endpoint, None);

    with_telemetry(&fixture, "\n[telemetry]\n");
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.start_only.otlp_endpoint, None);
}

#[test]
fn a_telemetry_endpoint_loads_into_the_start_only_keys() {
    let fixture = Fixture::valid();
    with_telemetry(
        &fixture,
        "\n[telemetry]\notlp_endpoint = \"http://127.0.0.1:4318\"\n",
    );
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(
        loaded.snapshot.start_only.otlp_endpoint.as_deref(),
        Some("http://127.0.0.1:4318")
    );
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
}

#[test]
fn a_telemetry_endpoint_that_is_not_an_http_url_refuses_the_load() {
    for bad in ["not a url", "grpc://collector:4317", "127.0.0.1:4318"] {
        let fixture = Fixture::valid();
        with_telemetry(
            &fixture,
            &format!("\n[telemetry]\notlp_endpoint = \"{bad}\"\n"),
        );
        let error = load_config(&fixture.options()).unwrap_err();
        let keys: Vec<&str> = error.issues().iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, vec!["start_only.otlp_endpoint"], "{bad}");
    }
}

/// 旧配置（没有 `[auth.oidc]`、`[web]`、`[push]`）照常加载：不登录、托管网页、推送开着但没有 subject。
#[test]
fn a_config_without_auth_web_or_push_sections_loads_with_the_old_behaviour() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    assert!(loaded.issues.is_empty(), "{:?}", loaded.issues);
    let start = &loaded.snapshot.start_only;
    assert!(start.oidc.is_none());
    assert!(start.web_serve);
    assert!(start.web_dir.is_none());
    assert!(start.push.enabled);
    assert!(start.push.subject.is_none());
}

/// `[auth.oidc]` 读得出来：地址去掉尾斜杠、名单去空白与空项、密钥变量名有默认值；`[web] serve = false`
/// 与 `[push]` 一并读。
#[test]
fn the_oidc_web_and_push_sections_are_read_and_normalised() {
    let fixture = Fixture::valid();
    let text = format!(
        r#"{}
[auth.oidc]
issuer = " https://id.example.com/ "
client_id = "komo"
allowed_subjects = [" u-1 ", ""]
allowed_emails = ["Me@Example.com"]
public_url = "https://komo.example.com/"

[web]
serve = false

[push]
enabled = false
subject = "mailto:me@example.com"
"#,
        Fixture::config_text("chat-a", "medium")
    );
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    let start = &loaded.snapshot.start_only;
    let oidc = start.oidc.as_ref().expect("读到 [auth.oidc]");
    assert_eq!(oidc.issuer, "https://id.example.com");
    assert_eq!(oidc.public_url, "https://komo.example.com");
    assert_eq!(oidc.allowed_subjects, ["u-1"]);
    assert_eq!(oidc.allowed_emails, ["Me@Example.com"]);
    assert_eq!(oidc.client_secret_env, "KOMO_OIDC_CLIENT_SECRET");
    assert_eq!(
        komo_kernel::protocol::config::OidcConfig::callback_url(&oidc.public_url),
        "https://komo.example.com/auth/callback"
    );
    assert!(!start.web_serve);
    assert!(!start.push.enabled);
    assert_eq!(start.push.subject.as_deref(), Some("mailto:me@example.com"));
    // 没有密钥变量：只是一条警告，仍能加载。
    assert!(
        loaded
            .issues
            .iter()
            .any(|issue| issue.key.as_str() == "auth.oidc.client_secret_env"),
        "{:?}",
        loaded.issues
    );
}

/// `[auth.google]`：公开地址和邮箱名单沿用 `[auth.oidc]`，`sub` 名单不沿用；单独写它拒绝加载。
#[test]
fn google_login_shares_the_public_address_but_not_the_subjects() {
    let fixture = Fixture::valid();
    let google = "\n[auth.google]\nclient_id = \"g\"\n";
    let with = |auth: &str| {
        let text = format!("{}\n{auth}", Fixture::config_text("chat-a", "medium"));
        write(&fixture.sources().config, &text);
        load_config(&fixture.options())
    };
    let loaded = with(&format!(
        "[auth.oidc]\nissuer = \"https://id.example.com\"\nclient_id = \"komo\"\nallowed_subjects = [\"u-1\"]\n\
         allowed_emails = [\"me@example.com\"]\npublic_url = \"https://komo.example.com\"\n{google}"
    ))
    .unwrap();
    let start = &loaded.snapshot.start_only;
    assert_eq!(start.oidc.as_ref().unwrap().name, "id.example.com");
    let login = start.google.as_ref().expect("读到 [auth.google]");
    assert_eq!(login.issuer, "https://accounts.google.com");
    assert_eq!(login.public_url, "https://komo.example.com");
    assert_eq!(login.allowed_emails, ["me@example.com"]);
    assert!(login.allowed_subjects.is_empty());
    assert!(
        loaded
            .issues
            .iter()
            .any(|issue| issue.key.as_str() == "auth.google.client_secret_env"),
        "{:?}",
        loaded.issues
    );
    let alone = with(google).unwrap_err();
    assert!(alone.to_string().contains("auth.oidc"), "{alone}");
}

/// `[telegram]`（`docs/telegram.md`）：有这一节就开，token 变量名有默认值、端点去掉尾部斜杠；
/// operator 不是正整数、端点不是 http(s) 地址都拒绝加载并点名键。
#[test]
fn the_telegram_fallback_is_read_and_its_operator_and_endpoint_are_checked() {
    let fixture = Fixture::valid();
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.snapshot.start_only.telegram, None);

    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[telegram]\noperator = 4242\nendpoint = \"https://tg.example.com/\"\n");
    write(&fixture.sources().config, &text);
    let loaded = load_config(&fixture.options()).unwrap();
    let telegram = loaded
        .snapshot
        .start_only
        .telegram
        .clone()
        .expect("配了就有");
    assert_eq!(telegram.operator, 4242);
    assert_eq!(
        telegram.token_env,
        komo_kernel::protocol::config::DEFAULT_TELEGRAM_TOKEN_ENV
    );
    assert_eq!(telegram.endpoint.as_deref(), Some("https://tg.example.com"));

    for (section, key) in [
        ("[telegram]\noperator = 0\n", "telegram.operator"),
        (
            "[telegram]\noperator = 1\nendpoint = \"tg.example.com\"\n",
            "telegram.endpoint",
        ),
    ] {
        let mut text = Fixture::config_text("chat-a", "medium");
        text.push_str(&format!("\n{section}"));
        write(&fixture.sources().config, &text);
        let error = load_config(&fixture.options()).unwrap_err();
        assert!(
            error.issues().iter().any(|issue| issue.key.as_str() == key),
            "{key}：{:?}",
            error.issues()
        );
    }
}

/// `[memory.hindsight]`（`docs/lean.md` §5）：bank 默认 `komo`，地址去掉尾部斜杠；老配置里的 `mode` 不拦加载；
/// 地址不是 http(s)、bank 带进不了 URL 路径的字符都拒绝加载并点名键。
#[test]
fn the_hindsight_provider_is_read_with_defaults_and_checked() {
    let fixture = Fixture::valid();
    let with = |section: &str| {
        // 夹具里已经有 `[memory]`：子表单独追加即可。
        let mut text = Fixture::config_text("chat-a", "medium");
        text.push_str(&format!("\n[memory.hindsight]\n{section}"));
        write(&fixture.sources().config, &text);
        load_config(&fixture.options())
    };

    let loaded = with("url = \"http://localhost:8888/\"\n").unwrap();
    let hindsight = loaded
        .snapshot
        .start_only
        .hindsight
        .clone()
        .expect("配了就有");
    assert_eq!(hindsight.url, "http://localhost:8888");
    assert_eq!(hindsight.bank, "komo");

    // 生产配置里留着 `mode = "primary"`：不再有这个选项，写着也不拦加载。
    let loaded = with("url = \"http://h:8888\"\nbank = \"me\"\nmode = \"primary\"\n").unwrap();
    assert_eq!(
        loaded.snapshot.start_only.hindsight.clone().unwrap().bank,
        "me"
    );

    for (section, key) in [
        ("url = \"localhost:8888\"\n", "memory.hindsight.url"),
        (
            "url = \"http://h\"\nbank = \"a/b\"\n",
            "memory.hindsight.bank",
        ),
    ] {
        let error = with(section).unwrap_err();
        assert!(
            error.issues().iter().any(|issue| issue.key.as_str() == key),
            "{key}：{:?}",
            error.issues()
        );
    }
}

/// 召回的重排分数下限从 `.env` 的 `KOMO_HINDSIGHT_MIN_RERANKER` 读：没写用默认，写了用它；
/// 不是 0–1 的数拒绝加载并点名这个变量，不悄悄换成默认。
#[test]
fn the_hindsight_rerank_floor_comes_from_the_env_file() {
    use komo_kernel::protocol::config::{
        DEFAULT_HINDSIGHT_MIN_RERANKER, HINDSIGHT_MIN_RERANKER_ENV,
    };

    let fixture = Fixture::valid();
    let mut text = Fixture::config_text("chat-a", "medium");
    text.push_str("\n[memory.hindsight]\nurl = \"http://h:8888\"\n");
    write(&fixture.sources().config, &text);
    let with_env = |extra: &str| {
        write(
            &fixture.sources().env,
            &format!("{}{extra}", Fixture::env_text()),
        );
        load_config(&fixture.options())
    };
    let floor = |loaded: Loaded| {
        loaded
            .snapshot
            .start_only
            .hindsight
            .clone()
            .unwrap()
            .min_reranker
    };

    assert_eq!(floor(with_env("").unwrap()), DEFAULT_HINDSIGHT_MIN_RERANKER);
    assert_eq!(
        floor(with_env(&format!("{HINDSIGHT_MIN_RERANKER_ENV}=0.5\n")).unwrap()),
        0.5
    );
    for bad in ["abc", "1.5", "-0.1"] {
        let error = with_env(&format!("{HINDSIGHT_MIN_RERANKER_ENV}={bad}\n")).unwrap_err();
        assert!(
            error
                .issues()
                .iter()
                .any(|issue| issue.key.as_str() == HINDSIGHT_MIN_RERANKER_ENV),
            "{bad}：{:?}",
            error.issues()
        );
    }
}

#[test]
fn model_price_loads_and_validates() {
    let fixture = Fixture::valid();
    let config = format!(
        "{}\n\
         [model.priced]\n\
         type = \"completion\"\n\
         model_provider = \"openrouter\"\n\
         model = \"claude-sonnet\"\n\
         price = {{ input = 3.0, cached_input = 0.3, cache_write = 6.0, output = 15.0 }}\n",
        Fixture::config_text("chat-a", "medium")
    );
    crate::config::testing::write(&fixture.sources().config, &config);
    let loaded = load_config(&fixture.options()).unwrap();
    let priced = loaded.snapshot.model_catalog.completion("priced").unwrap();
    let price = priced.price.expect("price loaded");
    assert_eq!(price.input, 3.0);
    assert_eq!(price.cached_input, Some(0.3));
    assert_eq!(price.cache_write, Some(6.0));
    assert_eq!(price.output, 15.0);

    let bad = format!(
        "{}\n\
         [model.priced]\n\
         type = \"completion\"\n\
         model_provider = \"openrouter\"\n\
         model = \"claude-sonnet\"\n\
         price = {{ input = -1.0, output = 15.0 }}\n",
        Fixture::config_text("chat-a", "medium")
    );
    crate::config::testing::write(&fixture.sources().config, &bad);
    let err = load_config(&fixture.options()).unwrap_err();
    let keys: Vec<_> = err.issues().iter().map(|i| i.key.as_str()).collect();
    assert!(keys.contains(&"model.priced.price.input"), "{keys:?}");
}

fn sealed_and_plain(fixture: &Fixture) -> String {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    read(&fixture.sources().sealed) + &read(&fixture.sources().env)
}

/// `.env` 里的密钥收走之后磁盘上没有明文；再往里写一行，照样收走并盖过原来的。
#[test]
fn keys_in_the_env_file_are_sealed_and_later_lines_replace_them() {
    let fixture = Fixture::valid();
    let holder = fixture.holder();
    holder.import_env().unwrap();
    assert!(!holder.changed_since(), "自己收走的不算有人改了配置");
    assert!(!sealed_and_plain(&fixture).contains(SECRET_VALUE));
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.secrets.get("KOMO_LLM_API_KEY"), Some(SECRET_VALUE));
    assert_eq!(loaded.issues, []);

    let tricky = "it's $HOME \\n \"quoted\"\n第二行 # 不是注释";
    let line = tricky
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('\n', "\\n");
    let text = format!("KOMO_LLM_API_KEY=sk-rotated-9999\nTRICKY=\"{line}\"\nEMPTY=\n");
    write(&fixture.sources().env, &text);
    holder.reload().unwrap();
    let check = |secrets: &komo_llm::Secrets| {
        assert_eq!(secrets.get("KOMO_LLM_API_KEY"), Some("sk-rotated-9999"));
        assert_eq!(secrets.get("TRICKY"), Some(tricky));
        let memory = format!("{SECRET_VALUE}-memory");
        assert_eq!(secrets.get("KOMO_MEMORY_API_KEY"), Some(memory.as_str()));
    };
    check(&holder.secrets());
    holder.import_env().unwrap();
    holder.reload().unwrap();
    check(&holder.secrets());
    assert!(!sealed_and_plain(&fixture).contains("sk-rotated-9999"));
}

/// 命令行也要读配置，但只读：搬密钥是 Gateway 的事。
#[test]
fn loading_the_config_does_not_move_keys_out_of_the_env_file() {
    let fixture = Fixture::valid();
    fixture.holder();
    env_text(fixture.path()).unwrap();
    let env = std::fs::read_to_string(&fixture.sources().env).unwrap();
    assert_eq!(env, Fixture::env_text());
    assert!(!fixture.sources().sealed.exists());
}

/// 存不下密文时明文原样留着，否则密钥两头都没有。
#[test]
fn an_env_file_that_cannot_be_sealed_is_left_alone() {
    let fixture = Fixture::valid();
    write(
        &fixture.path().join(".config"),
        "占着位置，钥匙目录建不出来",
    );
    let holder = fixture.holder();
    assert!(holder.import_env().is_err());
    let env = std::fs::read_to_string(&fixture.sources().env).unwrap();
    assert_eq!(env, Fixture::env_text());
    assert!(!fixture.sources().sealed.exists());
}

/// 钥匙丢了：照样起得来并说清楚；把密钥重新写进 `.env` 就恢复。
#[test]
fn losing_the_key_is_reported_and_writing_the_env_file_again_recovers() {
    let fixture = Fixture::valid();
    fixture.holder().import_env().unwrap();
    std::fs::remove_dir_all(fixture.path().join(".config")).unwrap();

    let loaded = load_config(&fixture.options()).unwrap();
    assert!(!loaded.secrets.has("KOMO_LLM_API_KEY"));
    let locked = |issues: &[ConfigIssue]| issues.iter().any(|i| i.key.as_str() == SEALED_ENV_FILE);
    assert!(locked(&loaded.issues), "{:?}", loaded.issues);
    assert!(env_text(fixture.path()).is_err());

    write(&fixture.sources().env, &Fixture::env_text());
    fixture.holder().import_env().unwrap();
    let loaded = load_config(&fixture.options()).unwrap();
    assert_eq!(loaded.secrets.get("KOMO_LLM_API_KEY"), Some(SECRET_VALUE));
    assert!(!locked(&loaded.issues));
}

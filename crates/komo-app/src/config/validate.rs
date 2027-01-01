//! 配置校验（§3、§11.2、§13.3）。
//!
//! **配置校验接口与热重载共用这一个函数。**两条性质写在结构里：每个问题都带
//! **键路径**（错在哪一行，不是"配置有问题"），以及**一次报全**——遇到第一个错误不停，
//! 因为改配置的人希望一次改完。
//!
//! 校验只看快照：凭证存在与否由 [`ConfigSnapshot::credentials`] 里有没有那一行回答
//! （装填时空值不入表），所以校验函数拿不到、也不需要凭证的值。

use komo_kernel::protocol::config::{
    ConfigIssue, ConfigSnapshot, HINDSIGHT_MIN_RERANKER_ENV, IssueSeverity, KeyPath, glob_matches,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::memory::MemoryScope;
use komo_kernel::types::model::{CatalogModel, ModelConfig};

use komo_llm::EffortCapabilities;

/// 向量维度的可信范围。小于 1 是结构错误，大得离谱的是打字错误——两者都会在第一次
/// 建索引时才炸，而那时人已经走了。

/// 校验一份快照。**配置校验接口与重载共用它**（§3 第 1 步）。
pub fn validate(snapshot: &ConfigSnapshot) -> Vec<ConfigIssue> {
    validate_with(snapshot, &EffortCapabilities::builtin())
}

/// 同上，但由调用方给出 effort 档位声明（新后端还没进内建表时用）。
pub fn validate_with(snapshot: &ConfigSnapshot, caps: &EffortCapabilities) -> Vec<ConfigIssue> {
    let mut issues = Vec::new();

    check_start_only(snapshot, &mut issues);
    for (alias, model) in &snapshot.model_catalog.entries {
        let key = format!("model.{alias}");
        if alias.trim().is_empty() {
            issues.push(error("model", "模型 alias 不能为空"));
        }
        if model.name().trim().is_empty() {
            issues.push(error(&format!("{key}.name"), "显示名不能为空"));
        }
        match model {
            CatalogModel::Completion { config, .. } if config.driver().is_some() => {}
            CatalogModel::Completion { config, .. } => {
                check_model(config, &key, snapshot, caps, &mut issues);
                if let Some(fallback) = model.fallback() {
                    let key = format!("{key}.fallback");
                    if fallback == alias {
                        issues.push(error(&key, "备用模型不能是它自己"));
                    } else if snapshot.model_catalog.get(fallback).is_none() {
                        issues.push(error(&key, format!("没有 [model.{fallback}]")));
                    } else if snapshot
                        .model_catalog
                        .completion(fallback)
                        .is_some_and(|model| model.driver().is_some())
                    {
                        issues.push(error(&key, "备用模型不能是外部 agent"));
                    }
                }
                if config.context_window == Some(0) {
                    issues.push(error(
                        &format!("{key}.context_window"),
                        "context_window 不能是 0",
                    ));
                }
                if let Some(price) = config.price {
                    for (field, val) in [
                        ("input", Some(price.input)),
                        ("cached_input", price.cached_input),
                        ("cache_write", price.cache_write),
                        ("output", Some(price.output)),
                    ] {
                        if let Some(v) = val
                            && (!v.is_finite() || v < 0.0)
                        {
                            issues.push(error(
                                &format!("{key}.price.{field}"),
                                "价格要是有限的非负数（USD / 百万 token）",
                            ));
                        }
                    }
                }
            }
        }
    }

    if snapshot.memory.extract_idle_secs == 0 {
        issues.push(error("memory.extract_idle", "extract_idle 要大于 0"));
    }

    check_execution(snapshot, &mut issues);
    check_compaction(snapshot, &mut issues);
    check_agents(snapshot, caps, &mut issues);
    check_mcp(snapshot, &mut issues);
    check_acp(snapshot, &mut issues);

    issues.sort_by(|a, b| a.key.cmp(&b.key).then(a.severity.cmp(&b.severity)));
    issues
}

/// 重载时原来有凭证、现在没有了的模型：各报一条错，免得一次手误让在跑的模型断掉。
/// 本来就没填过密钥的、新加进来的模型不算。
pub fn lost_credentials(previous: &ConfigSnapshot, next: &ConfigSnapshot) -> Vec<ConfigIssue> {
    let missing = |snapshot: &ConfigSnapshot, alias: &str| {
        let model = snapshot.model_catalog.completion(alias)?;
        (model.auth.is_none() && !snapshot.credentials.contains_key(&model.api_key_env))
            .then_some(model.api_key_env.clone())
    };
    next.model_catalog
        .entries
        .keys()
        .filter(|alias| previous.model_catalog.get(alias).is_some())
        .filter(|alias| missing(previous, alias).is_none())
        .filter_map(|alias| {
            let name = missing(next, alias)?;
            Some(error(
                &format!("model.{alias}.api_key_env"),
                format!(
                    "`{name}` 没有值了，而这个模型正在用它；密钥在「设置 › 保险库」里填，config.toml 里只写变量名"
                ),
            ))
        })
        .collect()
}

/// 有没有致命问题——有就**不装上**（§3 第 1 步）。
pub fn has_errors(issues: &[ConfigIssue]) -> bool {
    issues
        .iter()
        .any(|issue| issue.severity == IssueSeverity::Error)
}

fn error(key: &str, message: impl Into<String>) -> ConfigIssue {
    ConfigIssue {
        key: KeyPath::new(key),
        severity: IssueSeverity::Error,
        message: message.into(),
    }
}

fn warning(key: &str, message: impl Into<String>) -> ConfigIssue {
    ConfigIssue {
        key: KeyPath::new(key),
        severity: IssueSeverity::Warning,
        message: message.into(),
    }
}

fn check_start_only(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let listen = &snapshot.start_only.listen;
    if listen.parse::<std::net::SocketAddr>().is_err() {
        issues.push(error(
            "start_only.listen",
            format!("`{listen}` 不是一个 `地址:端口`"),
        ));
    }
    if let Some(endpoint) = &snapshot.start_only.otlp_endpoint {
        let valid = reqwest::Url::parse(endpoint)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some());
        if !valid {
            issues.push(error(
                "start_only.otlp_endpoint",
                format!("`{endpoint}` 不是 http(s) 地址（形如 http://127.0.0.1:4318）"),
            ));
        }
    }
    for host in &snapshot.start_only.trusted_hosts {
        if host.contains("://") || host.contains('/') || host.chars().any(char::is_whitespace) {
            issues.push(error(
                "start_only.trusted_hosts",
                format!("`{host}` 要写成主机名（可带端口），不带协议与路径，如 komo.example.com"),
            ));
        }
    }
    if snapshot.start_only.web_serve
        && let Some(dir) = &snapshot.start_only.web_dir
        && !dir.is_dir()
    {
        // 没有目录只是没有网页，不拦 Gateway 启动。
        issues.push(warning(
            "start_only.web_dir",
            format!("`{}` 不是目录：Gateway 不提供网页", dir.display()),
        ));
    }
    check_oidc(snapshot, issues);
    check_google(snapshot, issues);
    check_easytier(snapshot, issues);
    check_telegram(snapshot, issues);
    check_hindsight(snapshot, issues);
    if let Some(subject) = &snapshot.start_only.push.subject
        && !(subject.starts_with("mailto:") || subject.starts_with("https://"))
    {
        issues.push(error(
            "push.subject",
            format!("`{subject}` 要写成 mailto:你@example.com 或 https:// 地址（VAPID 的 sub，RFC 8292）"),
        ));
    }
    if !snapshot.start_only.web_serve && snapshot.start_only.web_dir.is_some() {
        issues.push(warning(
            "start_only.web_dir",
            "[web] serve = false：Gateway 不托管网页，[web] dir 不会被用到",
        ));
    }
    if !snapshot.start_only.data_dir.is_absolute() {
        issues.push(error(
            "start_only.data_dir",
            format!(
                "数据目录要是绝对路径，现在是 `{}`",
                snapshot.start_only.data_dir.display()
            ),
        ));
    }
}

/// `[auth.oidc]`：能不能登录。没配这一段不是错误（命令行仍用本机令牌），只是网页登不了；
/// 那条提示在 Gateway 的 `config check` 里补（它知道有没有配，这里没配就什么都不说，
/// 免得每份不登录的配置都带一条警告）。
fn check_hindsight(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let Some(hindsight) = &snapshot.start_only.hindsight else {
        return;
    };
    if !reqwest::Url::parse(&hindsight.url)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
    {
        issues.push(error(
            "memory.hindsight.url",
            format!(
                "`{}` 要是 http(s) 地址，如 http://localhost:8888",
                hindsight.url
            ),
        ));
    }
    // bank 名进 URL 路径。
    if !hindsight
        .bank
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    {
        issues.push(error(
            "memory.hindsight.bank",
            format!("`{}` 只能用字母、数字与 - _ . :", hindsight.bank),
        ));
    }
    if !(0.0..=1.0).contains(&hindsight.min_reranker) {
        issues.push(error(
            HINDSIGHT_MIN_RERANKER_ENV,
            ".env 里的这个值要是 0–1 的数（召回重排分数下限，如 0.3）",
        ));
    }
}

fn check_telegram(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let Some(telegram) = &snapshot.start_only.telegram else {
        return;
    };
    if telegram.operator <= 0 {
        issues.push(error(
            "telegram.operator",
            "operator 要写你自己的 Telegram 用户 id（正整数，给 @userinfobot 发条消息就能看到）",
        ));
    }
    if let Some(endpoint) = &telegram.endpoint
        && !reqwest::Url::parse(endpoint)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
    {
        issues.push(error(
            "telegram.endpoint",
            format!("`{endpoint}` 要是 http(s) 地址，如 https://api.telegram.org"),
        ));
    }
}

/// 一个公开根地址：http(s)://主机[:端口]，不带路径；非回环的 http 只警告。
fn check_public_url(public_url: &str, key: &str, issues: &mut Vec<ConfigIssue>) {
    let loopback = |url: &reqwest::Url| {
        matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        )
    };
    match reqwest::Url::parse(public_url) {
        Ok(url)
            if url.host().is_some()
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && matches!(url.scheme(), "http" | "https") =>
        {
            if url.scheme() == "http" && !loopback(&url) {
                issues.push(warning(
                    key,
                    "公开地址是 http：会话 cookie 不带 Secure，令牌明文过网。经反向代理或隧道访问时应填 https 地址",
                ));
            }
        }
        _ => issues.push(error(
            key,
            format!(
                "`{}` 要写成 komo 的公开根地址（http(s)://主机[:端口]，不带路径），回调地址由它拼成 <public_url>/auth/callback",
                public_url
            ),
        )),
    }
}

fn check_oidc(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let Some(oidc) = &snapshot.start_only.oidc else {
        return;
    };
    let loopback = |url: &reqwest::Url| {
        matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        )
    };
    match reqwest::Url::parse(&oidc.issuer) {
        Ok(url)
            if url.host().is_some()
                && url.query().is_none()
                && (url.scheme() == "https" || (url.scheme() == "http" && loopback(&url))) => {}
        _ => issues.push(error(
            "auth.oidc.issuer",
            format!(
                "`{}` 要是 https 地址（只有回环地址可以用 http），不带查询串，如 https://id.example.com",
                oidc.issuer
            ),
        )),
    }
    if oidc.client_id.is_empty() {
        issues.push(error("auth.oidc.client_id", "client_id 不能是空的"));
    }
    check_public_url(&oidc.public_url, "auth.oidc.public_url", issues);
    for url in &oidc.extra_public_urls {
        check_public_url(url, "auth.oidc.extra_public_urls", issues);
    }
    if oidc.allowed_subjects.is_empty() && oidc.allowed_emails.is_empty() {
        issues.push(error(
            "auth.oidc.allowed_subjects",
            "allowed_subjects 与 allowed_emails 至少要写一个：不在名单里的账号一律拒绝，名单为空就没有人能登录",
        ));
    }
    if !snapshot.credentials.contains_key(&oidc.client_secret_env) {
        issues.push(warning(
            "auth.oidc.client_secret_env",
            format!(
                "环境变量 {} 没有值：按公开客户端（只靠 PKCE、不带 secret）去换令牌，身份提供方那边的客户端要勾「公开客户端」",
                oidc.client_secret_env
            ),
        ));
    }
}

/// `[auth.google]`：公开地址在 [`check_oidc`] 里查过了。
fn check_google(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let Some(google) = &snapshot.start_only.google else {
        return;
    };
    if google.client_id.is_empty() {
        issues.push(error("auth.google.client_id", "client_id 不能是空的"));
    }
    if google.allowed_emails.is_empty() {
        issues.push(error(
            "auth.google.allowed_emails",
            "写上你的 Google 邮箱，或在 [auth.oidc] 里写 allowed_emails：名单为空就没有人能用 Google 登录",
        ));
    }
    if !snapshot.credentials.contains_key(&google.client_secret_env) {
        issues.push(warning(
            "auth.google.client_secret_env",
            format!(
                "环境变量 {} 没有值：Google 的网页客户端一定要密钥，没有就登不了",
                google.client_secret_env
            ),
        ));
    }
}

/// `[easytier]`：手机从公开地址拿配置、接头，直连也用它的证书。
fn check_easytier(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let https = snapshot
        .start_only
        .oidc
        .as_ref()
        .is_some_and(|oidc| oidc.public_url.starts_with("https://"));
    if snapshot.start_only.easytier && !https {
        issues.push(error(
            "easytier.enabled",
            "要先配好 [auth.oidc]，而且 public_url 是 https 地址：手机登录以后才会直连",
        ));
    }
}

fn check_model(
    model: &ModelConfig,
    key: &str,
    snapshot: &ConfigSnapshot,
    caps: &EffortCapabilities,
    issues: &mut Vec<ConfigIssue>,
) {
    let provider = model.provider.trim();
    let known = caps.knows_provider(provider);
    if provider.is_empty() {
        issues.push(error(&format!("{key}.api_backend"), "api_backend 不能为空"));
    } else if !known {
        let expected = format!(
            "生成协议只有 `{}`、`{}` 与 `{}`",
            komo_llm::CHAT_COMPLETIONS,
            komo_llm::RESPONSES,
            komo_llm::ANTHROPIC_MESSAGES,
        );
        issues.push(error(
            &format!("{key}.api_backend"),
            format!("不认识 api_backend `{provider}`：{expected}"),
        ));
    }
    check_base_url(&model.base_url, &format!("{key}.base_url"), issues);

    if model.model.trim().is_empty() {
        issues.push(error(&format!("{key}.model"), "模型名不能为空"));
    }

    match model.auth.as_deref() {
        Some(komo_llm::CHATGPT_AUTH) => {
            if !model.api_key_env.trim().is_empty() {
                issues.push(error(
                    &format!("{key}.auth"),
                    "auth = \"chatgpt\" 与 env_key / api_key_env 不能同时配置",
                ));
            }
            if provider != komo_llm::RESPONSES {
                issues.push(error(
                    &format!("{key}.auth"),
                    format!(
                        "auth = \"chatgpt\" 只允许 api_backend = \"{}\"",
                        komo_llm::RESPONSES
                    ),
                ));
            }
            if !snapshot
                .credentials
                .contains_key(komo_llm::codex_auth::CREDENTIAL_FINGERPRINT_KEY)
            {
                issues.push(error(
                    &format!("{key}.auth"),
                    format!(
                        "找不到 ChatGPT 凭证文件（{}）；去掉 auth，改用填 API key 的模型服务",
                        komo_llm::codex_auth::credentials_path(&snapshot.start_only.data_dir)
                            .display()
                    ),
                ));
            }
        }
        Some(other) => {
            issues.push(error(
                &format!("{key}.auth"),
                format!(
                    "不认识的 auth `{other}`：只有 \"{}\"",
                    komo_llm::CHATGPT_AUTH
                ),
            ));
        }
        None => {
            if model.api_key_env.trim().is_empty() {
                issues.push(error(
                    &format!("{key}.api_key_env"),
                    "要写凭证所在的**变量名**，不是凭证本身",
                ));
            } else if !snapshot.credentials.contains_key(&model.api_key_env) {
                // 只是警告：还没填密钥时 Gateway 也要起得来，好让人在网页里填。原来有值、重载后没了的
                // 由 `lost_credentials` 拦下，不装上。
                issues.push(warning(
                    &format!("{key}.api_key_env"),
                    format!(
                        "`{}` 还没有值，这个模型用不了；在网页「设置 › 模型」里填密钥，或写进 .env",
                        model.api_key_env
                    ),
                ));
            }
        }
    }

    if model.timeout_secs == 0 {
        issues.push(error(&format!("{key}.timeout_secs"), "超时不能是 0"));
    }

    // provider 都不认识，档位就无从谈起；上面已经报过，不再叠一条 effort 的错。
    if !known {
        return;
    }
    // §13.3：不支持的档位要指出**模型、配置位置及支持值**，不静默映射为另一档。
    if let Err(problem) = caps.check(model) {
        issues.push(error(&format!("{key}.effort"), problem.to_string()));
    }
}

fn check_base_url(base_url: &str, key: &str, issues: &mut Vec<ConfigIssue>) {
    let url = base_url.trim();
    if url.is_empty() {
        issues.push(error(key, "base_url 不能为空"));
    } else if !(url.starts_with("http://") || url.starts_with("https://")) {
        issues.push(error(
            key,
            format!("`{url}` 不是一个 http(s) 端点；相同协议可以连接不同端点，但要写全"),
        ));
    }
}

/// §6：Gateway 设置的输出长度。0 会让每一条工具结果都对模型空着——那不是一个配置，
/// 是一个静默的故障。
fn check_execution(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    if snapshot.execution.model_result_bytes == 0 {
        issues.push(error(
            "execution.model_result_bytes",
            "model_result_bytes 不能是 0（模型就什么都看不到了）",
        ));
    }
    let cap = komo_kernel::projection::DEFAULT_MODEL_RESULT_BYTES;
    if snapshot.execution.model_result_bytes > cap {
        issues.push(warning(
            "execution.model_result_bytes",
            format!("model_result_bytes 最大 {cap}，按 {cap} 算（再大会被模型后端整条换成报错）"),
        ));
    }
    if snapshot.execution.call_timeout_secs == 0 {
        issues.push(error(
            "execution.call_timeout_secs",
            "call_timeout_secs 不能是 0（每个工具调用一开始就超时）",
        ));
    }
    for (key, secs) in [
        (
            "execution.script_timeout_max_secs",
            snapshot.execution.script_timeout_max_secs,
        ),
        (
            "execution.worker_script_timeout_max_secs",
            snapshot.execution.worker_script_timeout_max_secs,
        ),
    ] {
        if secs == 0 {
            issues.push(error(
                key,
                format!(
                    "{} 不能是 0（脚本一开始就超时）",
                    key.trim_start_matches("execution.")
                ),
            ));
        }
    }
    let execution = &snapshot.execution;
    if execution.decay_full_sends == 0 {
        issues.push(error(
            "execution.decay_full_sends",
            "decay_full_sends 至少是 1（大结果总要完整给模型看一次）",
        ));
    }
    if execution.decay_threshold_bytes > 0
        && execution.decay_head_bytes + execution.decay_tail_bytes
            >= execution.decay_threshold_bytes
    {
        issues.push(error(
            "execution.decay_head_bytes",
            "decay_head_bytes + decay_tail_bytes 要小于 decay_threshold_bytes（否则摘录不比原文短）",
        ));
    }
}

/// `[compaction]`（§6）：比率与倍数要是有限的正数，否则决策里的算式没有意义；近期
/// 至少要留一点，切点才落得下。
fn check_compaction(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    let compaction = &snapshot.compaction;
    if !(compaction.window_ratio > 0.0 && compaction.window_ratio <= 1.0) {
        issues.push(error(
            "compaction.window_ratio",
            "window_ratio 要在 (0, 1] 之内（上下文到窗口的这一成就按贴着窗口处理）",
        ));
    }
    if compaction.keep_recent_tokens == 0 {
        issues.push(error(
            "compaction.keep_recent_tokens",
            "keep_recent_tokens 至少是 1（近期的轮次总要原样留着）",
        ));
    }
    if compaction.max_context_tokens <= compaction.keep_recent_tokens {
        issues.push(error(
            "compaction.max_context_tokens",
            "max_context_tokens 要大于 keep_recent_tokens（否则压完还在上限上，一轮一次摘要）",
        ));
    }
    if let Some(zone) = snapshot.owner.timezone.as_deref()
        && jiff::tz::TimeZone::get(zone).is_err()
    {
        issues.push(error(
            "owner.timezone",
            "owner.timezone 要写 IANA 时区名，如 \"Asia/Shanghai\"（不写 = 系统时区）",
        ));
    }
    if compaction.worker_max_context_tokens != 0
        && compaction.worker_max_context_tokens <= compaction.keep_recent_tokens
    {
        issues.push(error(
            "compaction.worker_max_context_tokens",
            "worker_max_context_tokens 要大于 keep_recent_tokens，或写 0 表示 worker 跟主会话一样",
        ));
    }
}

/// `[acp.agents.<name>]`（`docs/acp.md`）。
fn check_acp(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    for (name, agent) in &snapshot.acp {
        if agent.command.trim().is_empty() {
            issues.push(error(
                &format!("acp.agents.{name}.command"),
                "要写起它的命令，比如 agy",
            ));
        }
    }
}

/// `[mcp.servers.<name>]`（`docs/mcp.md`）：名字要进工具名（`mcp__<name>__<tool>`），只能是
/// 字母、数字、`_`、`-`；`read_only` / `outward` 写了白名单之外的工具是笔误，不会生效。
fn check_mcp(snapshot: &ConfigSnapshot, issues: &mut Vec<ConfigIssue>) {
    for (name, server) in &snapshot.mcp {
        let key = format!("mcp.servers.{name}");
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            issues.push(error(
                &key,
                "服务器名只能用字母、数字、_ 与 -（它要进工具名）",
            ));
        }
        if let Some(tools) = &server.tools {
            for tool in &server.read_only {
                if !tools.contains(tool) {
                    issues.push(warning(
                        &format!("{key}.read_only"),
                        format!("`{tool}` 不在 tools 里，这条只读声明不会生效"),
                    ));
                }
            }
            for pattern in &server.outward {
                if !tools.iter().any(|tool| {
                    tool == pattern || (pattern.contains('*') && glob_matches(pattern, tool))
                }) {
                    issues.push(warning(
                        &format!("{key}.outward"),
                        format!("`{pattern}` 没匹配上 tools 里的任何工具，这条对外声明不会生效"),
                    ));
                }
            }
        }
    }
}

/// bot 定义（`bots/<slug>/bot.toml` + `default_bot`）。
fn check_agents(
    snapshot: &ConfigSnapshot,
    caps: &EffortCapabilities,
    issues: &mut Vec<ConfigIssue>,
) {
    let agent = &snapshot.agent;
    if agent.agents.is_empty() {
        issues.push(error(
            "default_bot",
            "至少要有一个 bot（在 bots/<slug>/bot.toml 里定义）",
        ));
        return;
    }
    for (id, profile) in &agent.agents {
        let prefix = if profile.dir_name.is_empty() {
            format!("bots.{id}")
        } else {
            format!("bots.{}", profile.dir_name)
        };
        if profile.id != *id {
            issues.push(error(
                &format!("{prefix}.id"),
                format!("bot id `{}` 与键值 `{id}` 不一致", profile.id),
            ));
        }
        if id.trim().is_empty() {
            issues.push(error(&format!("{prefix}.id"), "bot 的 id 不能为空"));
        }
        if profile.name.trim().is_empty() {
            issues.push(error(&format!("{prefix}.name"), "bot 的 name 不能为空"));
        }
        if profile.model.trim().is_empty() {
            issues.push(error(
                &format!("{prefix}.model"),
                "每个 bot 都必须配置 model",
            ));
        } else if let Some(model_cfg) = snapshot.model_catalog.completion(&profile.model) {
            if let Some(agent) = model_cfg.driver()
                && profile.sandbox.is_read_only()
            {
                issues.push(error(
                    &format!("{prefix}.model"),
                    format!("只读的 Bot 不能用 {agent}：它自己动手，Komo 保证不了只读"),
                ));
            }
            if let Some(effort) = &profile.effort {
                let mut check = model_cfg.clone();
                check.effort = Some(effort.clone());
                if let Err(problem) = caps.check(&check) {
                    issues.push(error(&format!("{prefix}.effort"), problem.to_string()));
                }
            }
        } else {
            issues.push(error(
                &format!("{prefix}.model"),
                format!("`{}` 不在 [model.<alias>] 里", profile.model),
            ));
        }
        if matches!(profile.memory_scope, Some(MemoryScope::Agent { .. })) {
            issues.push(error(
                &format!("{prefix}.memory_scope"),
                "agent:<id> 是私有记忆的作用域，只能由 memory = \"private\" 的那个 bot 自己使用",
            ));
        }
        if profile.memory == MemoryMode::Private && profile.memory_scope.is_some() {
            issues.push(error(
                &format!("{prefix}.memory"),
                "memory = \"private\" 已经固定为 agent:<id> 作用域，不能再写 memory_scope",
            ));
        }
    }
    if agent.default_bot.trim().is_empty() {
        issues.push(error("default_bot", "要指名默认 bot（default_bot）"));
    } else if agent.get(&agent.default_bot).is_none() {
        issues.push(error(
            "default_bot",
            format!(
                "`{}` 不在现有 bot 里；现有 id 是：{}",
                agent.default_bot,
                agent.agents.keys().cloned().collect::<Vec<_>>().join("、")
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::testing::snapshot_fixture;
    use komo_kernel::protocol::config::{McpServerConfig, McpTransport, OidcConfig};
    use komo_kernel::types::model::Effort;

    fn keys(issues: &[ConfigIssue]) -> Vec<&str> {
        issues.iter().map(|i| i.key.as_str()).collect()
    }

    fn mcp_server(tools: Option<Vec<&str>>, read_only: Vec<&str>) -> McpServerConfig {
        McpServerConfig {
            transport: McpTransport::Http {
                url: "http://127.0.0.1:1/mcp".into(),
                bearer_token_env: None,
                oauth: false,
                oauth_client: None,
                oauth_scopes: vec![],
            },
            tools: tools.map(|tools| tools.into_iter().map(String::from).collect()),
            read_only: read_only.into_iter().map(String::from).collect(),
            description: None,
            exposure: Default::default(),
            tool_exposure: Default::default(),
            outward: vec![],
            enabled: true,
            disabled_tools: vec![],
            own: None,
        }
    }

    #[test]
    fn an_agent_without_a_command_is_refused() {
        let mut snapshot = snapshot_fixture();
        let agent = serde_json::from_value(serde_json::json!({ "command": " " })).unwrap();
        snapshot.acp.insert("agy".into(), agent);
        assert_eq!(keys(&validate(&snapshot)), vec!["acp.agents.agy.command"]);
    }

    #[test]
    fn an_mcp_server_name_that_cannot_go_into_a_tool_name_is_refused() {
        let mut snapshot = snapshot_fixture();
        snapshot
            .mcp
            .insert("my server".into(), mcp_server(None, vec![]));
        assert_eq!(keys(&validate(&snapshot)), vec!["mcp.servers.my server"]);
    }

    #[test]
    fn an_outward_pattern_matching_no_allowed_tool_is_a_warning() {
        let mut snapshot = snapshot_fixture();
        let mut server = mcp_server(Some(vec!["search", "push_branch"]), vec![]);
        server.outward = vec!["push_*".into(), "delete".into()];
        snapshot.mcp.insert("gh".into(), server);
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["mcp.servers.gh.outward"]);
        assert!(
            issues[0].message.contains("`delete`"),
            "{}",
            issues[0].message
        );
    }

    #[test]
    fn read_only_outside_the_allow_list_is_a_warning() {
        let mut snapshot = snapshot_fixture();
        snapshot.mcp.insert(
            "gh".into(),
            mcp_server(Some(vec!["search"]), vec!["search", "push"]),
        );
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["mcp.servers.gh.read_only"]);
        assert_eq!(issues[0].severity, IssueSeverity::Warning);
    }

    #[test]
    fn a_model_result_budget_above_the_cap_is_a_warning() {
        let mut snapshot = snapshot_fixture();
        snapshot.execution.model_result_bytes = 51200;
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["execution.model_result_bytes"]);
        assert_eq!(issues[0].severity, IssueSeverity::Warning);
        assert!(issues[0].message.contains("30720"), "{:?}", issues[0]);
    }

    fn oidc() -> OidcConfig {
        OidcConfig {
            name: "Pocket ID".into(),
            issuer: "https://id.example.com".into(),
            client_id: "komo".into(),
            client_secret_env: "KOMO_OIDC_CLIENT_SECRET".into(),
            allowed_subjects: vec!["u-1".into()],
            allowed_emails: vec![],
            public_url: "https://komo.example.com".into(),
            extra_public_urls: vec![],
        }
    }

    /// 带着 `[auth.oidc]` 校验一遍，只给 `auth.oidc` 与 `push` 下的问题。
    fn oidc_issues(edit: impl FnOnce(&mut OidcConfig), with_secret: bool) -> Vec<ConfigIssue> {
        let mut snapshot = snapshot_fixture();
        let mut config = oidc();
        edit(&mut config);
        if with_secret {
            snapshot.credentials.insert(
                config.client_secret_env.clone(),
                komo_kernel::types::digest::ContentHash::of_str("s3cret"),
            );
        }
        snapshot.start_only.oidc = Some(config);
        validate(&snapshot)
    }

    #[test]
    fn a_complete_oidc_block_is_clean_and_no_block_says_nothing() {
        assert_eq!(oidc_issues(|_| {}, true), vec![]);
        // 没配 [auth.oidc] 不是配置错误（命令行仍用本机令牌）。
        assert_eq!(validate(&snapshot_fixture()), vec![]);
    }

    #[test]
    fn every_oidc_field_that_cannot_work_is_refused_at_its_own_key() {
        let cases: Vec<(&str, Box<dyn FnOnce(&mut OidcConfig)>)> = vec![
            (
                "auth.oidc.issuer",
                Box::new(|c| c.issuer = "http://id.example.com".into()),
            ),
            (
                "auth.oidc.issuer",
                Box::new(|c| c.issuer = "https://id.example.com/?x=1".into()),
            ),
            (
                "auth.oidc.issuer",
                Box::new(|c| c.issuer = "not a url".into()),
            ),
            (
                "auth.oidc.client_id",
                Box::new(|c| c.client_id = String::new()),
            ),
            (
                "auth.oidc.public_url",
                Box::new(|c| c.public_url = "komo.example.com".into()),
            ),
            (
                "auth.oidc.public_url",
                Box::new(|c| c.public_url = "https://komo.example.com/app".into()),
            ),
            (
                "auth.oidc.public_url",
                Box::new(|c| c.public_url = "ftp://komo.example.com".into()),
            ),
            (
                "auth.oidc.extra_public_urls",
                Box::new(|c| c.extra_public_urls = vec!["https://komo.example.com/app".into()]),
            ),
            (
                "auth.oidc.allowed_subjects",
                Box::new(|c| c.allowed_subjects.clear()),
            ),
        ];
        for (key, edit) in cases {
            let issues = oidc_issues(edit, true);
            assert_eq!(keys(&issues), vec![key], "{issues:?}");
            assert_eq!(issues[0].severity, IssueSeverity::Error, "{key}");
        }
        // 一个邮箱名单就够了。
        let issues = oidc_issues(
            |c| {
                c.allowed_subjects.clear();
                c.allowed_emails = vec!["me@example.com".into()];
            },
            true,
        );
        assert_eq!(issues, vec![]);
    }

    #[test]
    fn easytier_needs_a_public_https_address() {
        let mut snapshot = snapshot_fixture();
        snapshot.start_only.easytier = true;
        assert_eq!(keys(&validate(&snapshot)), vec!["easytier.enabled"]);
        snapshot.start_only.oidc = Some(oidc());
        assert!(!keys(&validate(&snapshot)).contains(&"easytier.enabled"));
    }

    #[test]
    fn loopback_may_use_http_but_a_public_http_address_is_only_a_warning() {
        let local = oidc_issues(
            |c| {
                c.issuer = "http://127.0.0.1:9000".into();
                c.public_url = "http://localhost:8080".into();
            },
            true,
        );
        assert_eq!(local, vec![]);
        let public = oidc_issues(|c| c.public_url = "http://komo.example.com".into(), true);
        assert_eq!(keys(&public), vec!["auth.oidc.public_url"]);
        assert_eq!(public[0].severity, IssueSeverity::Warning);
    }

    #[test]
    fn a_missing_client_secret_is_a_warning_about_a_public_client() {
        let issues = oidc_issues(|_| {}, false);
        assert_eq!(keys(&issues), vec!["auth.oidc.client_secret_env"]);
        assert_eq!(issues[0].severity, IssueSeverity::Warning);
        assert!(issues[0].message.contains("KOMO_OIDC_CLIENT_SECRET"));
    }

    #[test]
    fn the_push_subject_must_be_mailto_or_https() {
        for ok in ["mailto:me@example.com", "https://komo.example.com"] {
            let mut snapshot = snapshot_fixture();
            snapshot.start_only.push.subject = Some(ok.into());
            assert_eq!(validate(&snapshot), vec![], "{ok}");
        }
        for bad in ["me@example.com", "http://komo.example.com", ""] {
            let mut snapshot = snapshot_fixture();
            snapshot.start_only.push.subject = Some(bad.into());
            assert_eq!(keys(&validate(&snapshot)), vec!["push.subject"], "{bad:?}");
        }
    }

    #[test]
    fn a_web_dir_beside_serve_false_is_a_warning_and_a_missing_dir_is_ignored_then() {
        let mut snapshot = snapshot_fixture();
        snapshot.start_only.web_serve = false;
        snapshot.start_only.web_dir = Some("/definitely/not/here".into());
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["start_only.web_dir"], "{issues:?}");
        assert!(issues[0].message.contains("serve = false"));
        // 托管时目录不存在才是「不提供网页」的那条提示。
        snapshot.start_only.web_serve = true;
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["start_only.web_dir"]);
        assert!(issues[0].message.contains("不是目录"), "{issues:?}");
    }

    #[test]
    fn a_healthy_snapshot_has_no_issues() {
        assert_eq!(validate(&snapshot_fixture()), vec![]);
    }

    #[test]
    fn an_unknown_provider_is_reported_at_the_provider_key_not_at_effort() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.provider = "unknown_chat_api".into();
        model.effort = Some(Effort::new("medium"));
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.api_backend"]);
        assert!(
            issues[0].message.contains("chat_completions")
                && issues[0].message.contains("responses")
                && issues[0].message.contains("anthropic_messages"),
            "{}",
            issues[0].message
        );
    }

    #[test]
    fn an_unsupported_effort_is_an_error_located_at_its_key() {
        let mut snapshot = snapshot_fixture();
        snapshot
            .model_catalog
            .completion_mut("chat")
            .unwrap()
            .effort = Some(Effort::new("ultra"));
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.effort"]);
        assert_eq!(issues[0].severity, IssueSeverity::Error);
        assert!(issues[0].message.contains("ultra"), "{:?}", issues[0]);
    }

    #[test]
    fn a_missing_credential_variable_is_located_at_the_role_that_names_it() {
        let mut snapshot = snapshot_fixture();
        snapshot
            .model_catalog
            .completion_mut("memory")
            .unwrap()
            .api_key_env = "KOMO_NOT_IN_ENV".into();
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.memory.api_key_env"]);
    }

    #[test]
    fn every_broken_key_is_reported_in_one_pass() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.effort = Some(Effort::new("ultra"));
        model.base_url = "llm.example.com".into();
        snapshot.start_only.listen = "nowhere".into();
        let issues = validate(&snapshot);
        assert_eq!(
            keys(&issues),
            vec![
                "model.chat.base_url",
                "model.chat.effort",
                "start_only.listen"
            ]
        );
    }

    #[test]
    fn a_trusted_host_with_a_scheme_is_refused() {
        let mut snapshot = snapshot_fixture();
        snapshot.start_only.trusted_hosts = vec!["komo.example.com:8443".into()];
        assert!(keys(&validate(&snapshot)).is_empty());
        snapshot.start_only.trusted_hosts = vec!["https://komo.example.com".into()];
        assert_eq!(keys(&validate(&snapshot)), vec!["start_only.trusted_hosts"]);
    }

    #[test]
    fn a_missing_web_dir_is_only_a_warning() {
        let mut snapshot = snapshot_fixture();
        snapshot.start_only.web_dir = Some("/nonexistent/komo/web".into());
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["start_only.web_dir"]);
        assert!(
            issues
                .iter()
                .all(|issue| issue.severity == IssueSeverity::Warning)
        );
    }

    #[test]
    fn a_private_memory_agent_cannot_also_name_a_memory_scope() {
        let mut snapshot = snapshot_fixture();
        let mut profile = komo_kernel::types::agent::AgentProfile::new("scribe");
        profile.model = "chat".into();
        profile.memory = MemoryMode::Private;
        profile.memory_scope = Some(MemoryScope::Personal);
        snapshot.agent.agents.insert("scribe".into(), profile);
        assert_eq!(keys(&validate(&snapshot)), vec!["bots.scribe.memory"]);
    }

    #[test]
    fn a_memory_scope_naming_an_agent_scope_is_refused() {
        let mut snapshot = snapshot_fixture();
        let mut profile = komo_kernel::types::agent::AgentProfile::new("scribe");
        profile.model = "chat".into();
        profile.memory_scope = Some(MemoryScope::Agent {
            agent_id: "helper".into(),
        });
        snapshot.agent.agents.insert("scribe".into(), profile);
        assert_eq!(keys(&validate(&snapshot)), vec!["bots.scribe.memory_scope"]);
    }

    /// `auth = "chatgpt"` 立得住：不读 `.env` 变量，只要凭证文件的指纹在快照里。
    #[test]
    fn a_chatgpt_auth_model_with_its_credential_file_present_has_no_issues() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.auth = Some(komo_llm::CHATGPT_AUTH.into());
        model.api_key_env = String::new();
        snapshot.credentials.insert(
            komo_llm::codex_auth::CREDENTIAL_FINGERPRINT_KEY.into(),
            komo_kernel::types::digest::ContentHash::of_str("token-file-contents"),
        );
        assert_eq!(validate(&snapshot), vec![]);
    }

    #[test]
    fn a_chatgpt_auth_model_without_its_credential_file_names_the_login_command() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.auth = Some(komo_llm::CHATGPT_AUTH.into());
        model.api_key_env = String::new();
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.auth"]);
        assert!(
            issues[0].message.contains("改用填 API key 的模型服务"),
            "{:?}",
            issues[0]
        );
    }

    #[test]
    fn auth_and_env_key_together_is_refused() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.auth = Some(komo_llm::CHATGPT_AUTH.into());
        snapshot.credentials.insert(
            komo_llm::codex_auth::CREDENTIAL_FINGERPRINT_KEY.into(),
            komo_kernel::types::digest::ContentHash::of_str("token-file-contents"),
        );
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.auth"]);
        assert!(issues[0].message.contains("同时配置"), "{:?}", issues[0]);
    }

    #[test]
    fn chatgpt_auth_only_works_with_the_responses_backend() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.auth = Some(komo_llm::CHATGPT_AUTH.into());
        model.api_key_env = String::new();
        model.provider = komo_llm::CHAT_COMPLETIONS.into();
        snapshot.credentials.insert(
            komo_llm::codex_auth::CREDENTIAL_FINGERPRINT_KEY.into(),
            komo_kernel::types::digest::ContentHash::of_str("token-file-contents"),
        );
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.auth"]);
        assert!(issues[0].message.contains("responses"), "{:?}", issues[0]);
    }

    #[test]
    fn an_unrecognized_auth_value_is_refused() {
        let mut snapshot = snapshot_fixture();
        let model = snapshot.model_catalog.completion_mut("chat").unwrap();
        model.auth = Some("some-other-mechanism".into());
        model.api_key_env = String::new();
        let issues = validate(&snapshot);
        assert_eq!(keys(&issues), vec!["model.chat.auth"]);
        assert!(
            issues[0].message.contains("some-other-mechanism"),
            "{:?}",
            issues[0]
        );
    }

    #[test]
    fn a_zero_extract_idle_is_rejected() {
        let mut snapshot = snapshot_fixture();
        snapshot.memory.extract_idle_secs = 0;
        assert_eq!(keys(&validate(&snapshot)), vec!["memory.extract_idle"]);
    }
}

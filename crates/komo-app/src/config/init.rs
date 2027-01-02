//! 第一次启动（`docs/komo_bot.md` §3）：在数据目录写一份带注释的最小 `config.toml`，再建一个
//! 权限 600 的 `.env` 模板。
//!
//! 只做"第一次能跑起来"需要的最小集合：一个助手、一个模型提供方占位、一个对话模型、
//! 默认模型、关键词记忆检索（没有 embedding 模型时默认的 hybrid 检索会校验失败）。渠道、
//! MCP、压缩、执行限额等都有默认值，需要时看设计文档再加。
//!
//! 已有的 `config.toml` **不覆盖**（也没有 `--force`）：它是操作者手写的东西，重新生成
//! 一份等于把它丢掉。已有的 `.env` 同样不碰——里面是凭证。

use std::io::Write;
use std::path::{Path, PathBuf};

use komo_kernel::types::agent::DEFAULT_BOT_NAME;

use super::file::Sources;

/// 模板里模型凭证的变量名（`.env` 里填它）。
pub const API_KEY_VARIABLE: &str = "KOMO_LLM_API_KEY";

/// 一次 `init` 做了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    pub home: PathBuf,
    pub config: PathBuf,
    pub env: PathBuf,
    /// `.env` 是这次新建的；`false` = 它已经在，原样没动。
    pub env_created: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InitError {
    #[error("{} 已经存在，不覆盖；想重新生成就先把它改名或删掉", .0.display())]
    ConfigExists(PathBuf),
    #[error("{}：{message}", path.display())]
    Io { path: PathBuf, message: String },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> InitError + '_ {
    move |error| InitError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

/// 在 `home` 里生成 `config.toml` 与 `.env` 模板。`config.toml` 已存在就报
/// [`InitError::ConfigExists`]，**什么都不写**。
pub fn init_home(home: &Path) -> Result<InitReport, InitError> {
    let sources = Sources::under(home);
    if sources.config.exists() {
        return Err(InitError::ConfigExists(sources.config));
    }
    std::fs::create_dir_all(home).map_err(io_error(home))?;

    // `create_new`：检查与创建之间有人抢先写了也不会被覆盖。
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sources.config)
    {
        Ok(mut file) => file
            .write_all(config_template().as_bytes())
            .map_err(io_error(&sources.config))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(InitError::ConfigExists(sources.config));
        }
        Err(error) => return Err(io_error(&sources.config)(error)),
    }

    let env_created = create_env(&sources.env)?;
    let bot_id = default_bot_id(&sources.config);
    write_default_bot(home, &bot_id)?;
    Ok(InitReport {
        home: home.to_path_buf(),
        config: sources.config,
        env: sources.env,
        env_created,
    })
}

/// 直接跑 `komo` 时用：全新的机器（没有 `config.toml`，也没有任何旧数据）就生成一份。
/// 有旧数据却没有 `config.toml` 多半是目录指错了或文件丢了，不替人新建，返回 `None`。
pub fn init_if_fresh(home: &Path) -> Result<Option<InitReport>, InitError> {
    let used = [
        "config.toml",
        "durable.db",
        "aux.db",
        "bots",
        ".env",
        super::SEALED_ENV_FILE,
    ]
    .iter()
    .any(|name| home.join(name).exists());
    if used {
        return Ok(None);
    }
    init_home(home).map(Some)
}

fn default_bot_id(config_path: &Path) -> String {
    std::fs::read_to_string(config_path)
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("default_bot = \""))
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| komo_kernel::types::ids::uuid_v7_at(jiff::Timestamp::now()).to_string())
}

fn write_default_bot(home: &Path, bot_id: &str) -> Result<(), InitError> {
    let dir = home.join("bots").join("assistant");
    std::fs::create_dir_all(&dir).map_err(io_error(&dir))?;
    let path = dir.join("bot.toml");
    if path.exists() {
        return Ok(());
    }
    let body = format!(
        "id = \"{bot_id}\"\n\
         name = \"{DEFAULT_BOT_NAME}\"\n\
         model = \"chat\"\n"
    );
    std::fs::write(&path, body).map_err(io_error(&path))?;
    let soul_path = dir.join("SOUL.md");
    if !soul_path.exists() {
        std::fs::write(&soul_path, "你是我的个人助手，回答用中文，简洁直接。\n")
            .map_err(io_error(&soul_path))?;
    }
    Ok(())
}

/// 建权限 600 的 `.env` 模板；已存在就不碰（返回 `false`）。
fn create_env(path: &Path) -> Result<bool, InitError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // 创建时就是 600，不存在"先 644 再改"的窗口。
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(env_template().as_bytes())
                .map_err(io_error(path))?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(io_error(path)(error)),
    }
}

/// 最小 `config.toml`。`default_bot` 必须在文件最前面：写在任何
/// `[表]` 之后的顶层键会落进那张表里（TOML 的规则），变成"不认识的键"。
pub fn config_template() -> String {
    let bot_id = komo_kernel::types::ids::uuid_v7_at(jiff::Timestamp::now()).to_string();
    format!(
        r#"# komo 配置（Gateway 第一次启动时生成）。保存后自动热重载；有错就沿用旧的，原因写在 Gateway 日志里。
# 完整说明：docs/komo_bot.md §3（配置）、docs/lean.md §9.8（bot 目录）。凭证写在同目录的 .env。

# 没有归属的入口（Automation、Telegram）走哪个 bot。这一行留在文件最前面。
default_bot = "{bot_id}"

# 模型服务：换成你实际用的。api_backend 可选 responses / chat_completions / anthropic_messages。
[model_providers.default]
base_url = "https://api.openai.com/v1"
api_backend = "responses"
env_key = "{API_KEY_VARIABLE}"          # 凭证在 .env 里的变量名
# timeout_secs = 120  # 等待响应头或正文多久没收到数据算超时；连续 3 次零字节超时停止重试

# 对话模型：model 换成服务提供的模型名；effort 不写就用模型默认。每个 bot 在各自的 bots/<slug>/bot.toml 指定 model。
[model.chat]
type = "completion"
model_provider = "default"
model = "gpt-5"

# 记忆交给 Hindsight（自建服务）：写上地址就开，不写记忆功能关闭。
# [memory.hindsight]
# url = "http://localhost:8888"

# 登录（部署成服务时用）：接标准 OIDC（Pocket ID、Cloudflare Access、公司 SSO 都行）。不配时只能在
# 这台机器上用 `komo gateway start` 给的链接登录。客户端密钥写在 .env 的 KOMO_OIDC_CLIENT_SECRET，不写在这里。
# [auth.oidc]
# issuer = "https://id.example.com"
# name = "Pocket ID"                           # 登录按钮上写的名字，省略时写 issuer 的主机名
# client_id = "komo"
# public_url = "https://komo.example.com"      # 回调地址 = <public_url>/auth/callback
# extra_public_urls = ["https://komo-lan.example.com"]   # 另外能登录的入口；每个的 /auth/callback 都要在提供方登记
# allowed_subjects = ["<你的 sub>"]            # 或 allowed_emails = ["me@example.com"]；不在名单里一律拒绝
# 登录页上再加一个「用 Google 登录」，要和 [auth.oidc] 一起写。密钥放 .env 的 KOMO_GOOGLE_CLIENT_SECRET；
# 在 Google Cloud 的 OAuth 客户端里登记同样的回调地址。
# [auth.google]
# client_id = "….apps.googleusercontent.com"
# allowed_emails = ["me@gmail.com"]            # 省略时用 [auth.oidc] 的

# 手机 App 登录后和这台机器直连，不绕公开地址，快很多（内置 EasyTier，不用装别的）。打开后会替 public_url
# 的域名向 Let's Encrypt 办一张证书，等于同意它的服务条款。
# [easytier]
# enabled = true

# 网页：默认由 Gateway 托管；网页单独发布（Cloudflare Pages 等）时关掉。
# [web]
# serve = false
# 浏览器推送（要 https）：默认开；subject 省略时用上面的 public_url。
# [push]
# enabled = true
# subject = "mailto:me@example.com"
"#
    )
}

/// `.env` 模板：只有模型凭证一行，值留空（空值按"没配"处理，配置校验会指出来）。
pub fn env_template() -> String {
    format!(
        "# komo 的凭证，只放在这里（权限 600，别提交到仓库）。\n\
         # config.toml 里 [model_providers.default] 的 env_key 指向下面这个变量，填上你的 API key：\n\
         {API_KEY_VARIABLE}=\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigHolder, LoadOptions};
    use komo_kernel::protocol::config::IssueSeverity;

    fn filled_env(key: &str) -> String {
        env_template().replace(
            &format!("{API_KEY_VARIABLE}=\n"),
            &format!("{API_KEY_VARIABLE}={key}\n"),
        )
    }

    /// 生成的文件填上 key 之后，走和 Gateway 启动一样的加载 + 校验（`ConfigHolder::load`）：
    /// 装得上、没有错误、也没有"不认识的键"（那是顶层键落进了某张表里的征兆）。
    #[test]
    fn the_generated_files_load_and_validate_once_the_key_is_filled_in() {
        let home = tempfile::tempdir().unwrap();
        let report = init_home(home.path()).unwrap();
        assert!(report.env_created);
        std::fs::write(&report.env, filled_env("sk-test")).unwrap();

        let holder = ConfigHolder::load(&LoadOptions::at(home.path())).expect("装得上");
        let snapshot = holder.current();
        let default_bot = snapshot.agent.default_bot.clone();
        assert!(!default_bot.is_empty());
        assert_eq!(snapshot.agent.default_profile().name, DEFAULT_BOT_NAME);
        assert!(home.path().join("bots/assistant/bot.toml").exists());
        assert_eq!(snapshot.model.model, "gpt-5");
        assert_eq!(snapshot.model.api_key_env, API_KEY_VARIABLE);
        assert!(
            holder
                .warnings()
                .iter()
                .all(|issue| issue.severity != IssueSeverity::Error),
            "{:?}",
            holder.warnings()
        );
        assert!(
            holder
                .warnings()
                .iter()
                .all(|issue| !issue.message.contains("不认识这个键")),
            "{:?}",
            holder.warnings()
        );
    }

    /// 没填 key 也装得上（好让人进网页填），警告里说出缺的变量名。
    #[test]
    fn the_untouched_template_loads_and_asks_for_the_api_key_by_name() {
        let home = tempfile::tempdir().unwrap();
        init_home(home.path()).unwrap();
        let holder = ConfigHolder::load(&LoadOptions::at(home.path())).expect("装得上");
        assert!(
            holder
                .warnings()
                .iter()
                .any(|issue| issue.message.contains(API_KEY_VARIABLE)),
            "{:?}",
            holder.warnings()
        );
    }

    /// 只有全新的目录才自动生成；有旧数据、没 config.toml 的不碰。
    #[test]
    fn only_a_fresh_home_is_set_up_automatically() {
        let root = tempfile::tempdir().unwrap();
        let fresh = root.path().join("fresh");
        assert!(init_if_fresh(&fresh).unwrap().is_some());
        assert!(fresh.join("config.toml").exists());
        assert!(init_if_fresh(&fresh).unwrap().is_none());

        let lost = root.path().join("lost");
        std::fs::create_dir_all(lost.join("bots")).unwrap();
        assert!(init_if_fresh(&lost).unwrap().is_none());
        assert!(!lost.join("config.toml").exists());
    }

    /// 已有 config.toml：拒绝，原文件一个字节都不动，也不顺手建 `.env`。
    #[test]
    fn an_existing_config_is_never_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        std::fs::write(&config, "# 我自己写的\n").unwrap();

        let error = init_home(home.path()).unwrap_err();
        assert_eq!(error, InitError::ConfigExists(config.clone()));
        assert!(error.to_string().contains("不覆盖"));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "# 我自己写的\n");
        assert!(!home.path().join(".env").exists());
    }

    /// 已有 `.env`（里面是凭证）原样不动，报告里说它不是这次建的。
    #[test]
    fn an_existing_env_file_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let env = home.path().join(".env");
        std::fs::write(&env, "FEISHU_APP_ID=cli_x\n").unwrap();

        let report = init_home(home.path()).unwrap();
        assert!(!report.env_created);
        assert_eq!(
            std::fs::read_to_string(&env).unwrap(),
            "FEISHU_APP_ID=cli_x\n"
        );
        assert!(home.path().join("config.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_new_env_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let report = init_home(home.path()).unwrap();
        let mode = std::fs::metadata(&report.env).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// 数据目录还不存在也行（第一次装机）。
    #[test]
    fn the_data_directory_is_created_when_missing() {
        let parent = tempfile::tempdir().unwrap();
        let home = parent.path().join("nested").join(".komo");
        let report = init_home(&home).unwrap();
        assert!(report.config.exists() && report.env.exists());
    }

    /// 顶层键在任何表之前：`default_bot` 在任何表之前。
    #[test]
    fn the_agent_declaration_comes_before_every_other_table() {
        let text = config_template();
        let first_table = text
            .lines()
            .position(|line| line.starts_with('['))
            .expect("有表");
        let default_bot = text
            .lines()
            .position(|line| line.starts_with("default_bot"))
            .expect("有 default_bot");
        assert!(default_bot < first_table);
    }
}

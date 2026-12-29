//! 环境：`KOMO_HOME`、`.env` 里的凭证，以及 `KOMO_*` 覆盖（§3、§11.2、§12）。
//!
//! **这是整个 crate 里唯一读环境变量的地方。**别处一律读当前 [`ConfigSnapshot`]
//! （§3 第 2 步），凭证则只以变量名出现在快照里，值由这里装进 [`Secrets`]。

use std::io;
use std::path::{Path, PathBuf};

use komo_llm::Secrets;
use komo_store::sealed;

use super::edit::put_line;
use super::file::Sources;
use super::holder::write_atomic;

/// 数据目录的环境变量。**唯一直接读的那个**（§12：「数据目录可通过配置或 KOMO_HOME
/// 改变」）。
pub const KOMO_HOME: &str = "KOMO_HOME";

/// `KOMO_*` 覆盖：文档只定义了 `KOMO_HOME`，这里再认一个监听地址，因为它和数据目录
/// 一样属于「启动时才定得下来、部署环境说了算」的那一小组键（§3 第 4 步）。
///
// TODO(decide: §3 只点名 KOMO_HOME。模型 / 渠道键要不要也接受 KOMO_* 覆盖没有定论；
// 在定下来之前只认这两个，其余一律以文件为准——多认一个键就是多一处"配置文件里写的
// 不算数"的地方。优先级按任务书：默认 < config.toml < 环境。
pub const KOMO_LISTEN: &str = "KOMO_LISTEN";

/// 搬空之后留在 `.env` 里的话。
const MOVED: &str = "\
# Komo 自己用的密钥已经加密存好，不在这个文件里了。看有哪些、改和删：网页「设置 › 保险库」。
# 也可以照旧在这里写一行 名字=值：在跑的 Gateway 会收走、加密存好，再把这里清空。
";

/// Komo 自己用的密钥（`docs/vault.md` §2）：整份 `.env` 格式的文字加密存在 `env.sealed`，`.env` 只是
/// 投递口。读的时候 `.env` 里写着的盖过已存的；搬走只由 Gateway 做（[`Self::import`]）。
pub(super) struct EnvStore {
    plain: PathBuf,
    sealed: PathBuf,
    key_dir: Option<PathBuf>,
}

pub(super) struct EnvText {
    pub text: String,
    /// 已存的那份打不开的原因；这时 `text` 里只有 `.env` 写着的。
    pub locked: Option<String>,
}

impl EnvStore {
    pub(super) fn new(home: &Path, sources: &Sources) -> Self {
        EnvStore {
            plain: sources.env.clone(),
            sealed: sources.sealed.clone(),
            key_dir: key_dir(home),
        }
    }

    fn plain_text(&self) -> io::Result<String> {
        match std::fs::read_to_string(&self.plain) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn read(&self) -> io::Result<EnvText> {
        let plain = self.plain_text()?;
        let stored = match &self.key_dir {
            Some(key_dir) => sealed::read(&self.sealed, key_dir).map_err(|error| error.to_string()),
            None if self.sealed.exists() => Err(NO_KEY_DIR.to_string()),
            None => Ok(None),
        };
        Ok(match stored {
            Ok(None) => EnvText {
                text: plain,
                locked: None,
            },
            Err(reason) => EnvText {
                text: plain,
                locked: Some(reason),
            },
            Ok(Some(mut text)) => {
                for (name, value) in self.assignments(&plain)? {
                    text = put_line(&text, &name, &quoted(&value));
                }
                EnvText { text, locked: None }
            }
        })
    }

    /// 加密存下整份，再把 `.env` 里已经存进去的清掉。
    pub(super) fn write(&self, text: &str) -> io::Result<()> {
        let key_dir = self
            .key_dir
            .as_ref()
            .ok_or_else(|| io::Error::other(NO_KEY_DIR))?;
        let same = matches!(sealed::read(&self.sealed, key_dir), Ok(Some(old)) if old == text);
        if !same {
            sealed::write(&self.sealed, key_dir, text).map_err(io::Error::other)?;
        }
        let stored = self.assignments(text)?;
        let left = self.assignments(&self.plain_text()?)?;
        // 有对不上的，是刚刚又有人写了一行：留给下一次收。
        if !left.is_empty() && left.iter().all(|pair| stored.contains(pair)) {
            write_atomic(&self.plain, MOVED, Some(0o600))?;
        }
        Ok(())
    }

    /// `.env` 里写着密钥就搬进密文；返回搬没搬。
    pub(super) fn import(&self) -> io::Result<bool> {
        if self.assignments(&self.plain_text()?)?.is_empty() {
            return Ok(false);
        }
        self.write(&self.read()?.text)?;
        Ok(true)
    }

    /// 有值的那些，后写的盖过先写的。
    fn assignments(&self, text: &str) -> io::Result<Vec<(String, String)>> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (name, value) in parse(text, &self.plain)? {
            pairs.retain(|(known, _)| *known != name);
            if !value.trim().is_empty() {
                pairs.push((name, value));
            }
        }
        Ok(pairs)
    }
}

const NO_KEY_DIR: &str = "找不到家目录，没有地方放解锁用的钥匙；设 KOMO_VAULT_KEY_DIR";

/// 解锁用的钥匙放哪：数据目录外面。`KOMO_VAULT_KEY_DIR` 指定，默认 `~/.config/komo`。
/// 测试里跟着数据目录走，不碰跑测试那个人的家目录。
pub fn key_dir(home: &Path) -> Option<PathBuf> {
    if cfg!(any(test, feature = "test-support")) {
        return Some(home.join(".config/komo"));
    }
    env_override("KOMO_VAULT_KEY_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(user_home().ok()?.join(".config/komo")))
}

/// 一个值在 `.env` 里的写法，总是一行：能原样写就用单引号，否则用双引号加转义。
fn quoted(value: &str) -> String {
    if !value.contains(['\'', '\n', '\r']) {
        return format!("'{value}'");
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\\' | '"' | '$' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn parse(text: &str, env_file: &Path) -> io::Result<Vec<(String, String)>> {
    dotenvy::from_read_iter(text.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|e| io::Error::other(format!("{}：{e}", env_file.display())))
}

/// `.env` 格式的文字读成凭证，再让**进程环境**覆盖它（默认 < 文件 < 环境）。文字由调用方给：Web 改配置
/// 时先拿**改后的**文本校验，校验过了才落盘（§3「从 Web 改模型配置」）。`env_file` 只用来写错误信息。
///
/// 自己解析而不是 `dotenvy::from_path`：后者会往进程环境里写，于是"谁读了环境"这件事就散到了整个进程里，
/// 而热重载还会让它越写越多。
pub fn secrets_from_text(text: Option<&str>, env_file: &Path) -> Result<Secrets, std::io::Error> {
    let mut secrets = Secrets::new();
    if let Some(text) = text {
        for (key, value) in parse(text, env_file)? {
            secrets.insert(key, value);
        }
    }
    for (key, value) in std::env::vars() {
        // 进程环境只补 `.env` 里出现过的凭证名与我们认识的 KOMO_* 键，别的不搬——
        // 整个进程环境搬进来等于把无关变量也变成"配置的一部分"。
        if secrets.get(&key).is_some() || is_credential_name(&key) {
            secrets.insert(key, value);
        }
    }
    Ok(secrets)
}

/// 看起来像凭证名的变量：`.env` 里没有、但操作者从环境里喂进来的那种。
fn is_credential_name(name: &str) -> bool {
    name.ends_with("_API_KEY")
        || name.ends_with("_TOKEN")
        || name.ends_with("_SECRET")
        || name.ends_with("_APP_ID")
}

/// 数据目录：`override_home` > `KOMO_HOME` > `~/.komo`。
pub fn resolve_home(override_home: Option<&Path>) -> Result<PathBuf, HomeError> {
    if let Some(home) = override_home {
        return Ok(home.to_path_buf());
    }
    if let Ok(home) = std::env::var(KOMO_HOME)
        && !home.trim().is_empty()
    {
        return Ok(PathBuf::from(home));
    }
    Ok(user_home()?.join(".komo"))
}

/// 当前用户的家目录。skills 的共享搜索路径（`~/.agents/skills`）也要它（§5.6）。
pub fn user_home() -> Result<PathBuf, HomeError> {
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"));
    match home {
        Ok(home) if !home.trim().is_empty() => Ok(PathBuf::from(home)),
        _ => Err(HomeError),
    }
}

/// `KOMO_*` 覆盖：只有我们认识的那几个键。
pub fn env_override(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("找不到家目录（HOME / USERPROFILE 都没有设置），请显式设置 KOMO_HOME")]
pub struct HomeError;

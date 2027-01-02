//! 上一份好的配置：每次装上配置就把原文留一份，启动时文件坏了拿它顶上，
//! 免得一处写错让整个 Gateway 起不来（`docs/komo_bot.md` §3）。
//!
//! 只留 `config.toml` 和各个 `bot.toml`，里面没有密钥；密钥照旧现读。

use std::io;
use std::path::{Path, PathBuf};

use komo_kernel::protocol::config::{ConfigIssue, ConfigSnapshot, IssueSeverity, KeyPath};

use super::file::Sources;
use super::{ConfigError, LoadOptions, Loaded, load_config, load_from};

fn dir(home: &Path) -> PathBuf {
    home.join("runtime").join("last-good")
}

/// 先照常加载；不行就用上一份好的，并留一条警告。两份都不行时报文件此刻的错。
pub fn load_or_last_good(options: &LoadOptions) -> Result<Loaded, ConfigError> {
    load_config(options).or_else(|error| fall_back(options, error))
}

pub(super) fn fall_back(options: &LoadOptions, error: ConfigError) -> Result<Loaded, ConfigError> {
    let Ok(home) = super::env::resolve_home(options.home.as_deref()) else {
        return Err(error);
    };
    let kept = dir(&home);
    let Ok(mut loaded) = load_from(options, &kept.join("config.toml"), Some(&kept.join("bots")))
    else {
        return Err(error);
    };
    let key = match error.issues().first() {
        Some(issue) => issue.key.clone(),
        None => KeyPath::new("config.toml"),
    };
    loaded.issues.push(ConfigIssue {
        key,
        severity: IssueSeverity::Warning,
        message: format!("{error}。现在用的是上一份好的配置；改对之后自动换上，不用重启"),
    });
    Ok(loaded)
}

pub fn has_last_good(home: &Path) -> bool {
    dir(home).join("config.toml").is_file()
}

/// 留下刚装上的这一份。读过之后文件又变了就不留：变了的那份还没校验过。
pub(super) fn keep(home: &Path, sources: &Sources, snapshot: &ConfigSnapshot) {
    if let Err(error) = write(home, sources, snapshot) {
        tracing::warn!(%error, "上一份好的配置没留下来");
    }
}

fn write(home: &Path, sources: &Sources, snapshot: &ConfigSnapshot) -> io::Result<()> {
    let good = dir(home);
    let parent = home.join("runtime");
    std::fs::create_dir_all(&parent)?;
    let fresh = tempfile::tempdir_in(&parent)?;
    let bots: Vec<PathBuf> = sources.bot_files();
    for path in std::iter::once(&sources.config).chain(&bots) {
        let target = match path.strip_prefix(&sources.bots_dir) {
            Ok(inside) => fresh.path().join("bots").join(inside),
            Err(_) => fresh.path().join("config.toml"),
        };
        std::fs::create_dir_all(target.parent().unwrap_or(fresh.path()))?;
        std::fs::write(target, std::fs::read(path)?)?;
    }
    let ours = |path: &Path| *path == sources.config || path.starts_with(&sources.bots_dir);
    let now = sources.stamps().into_iter().filter(|f| ours(&f.path));
    let then = snapshot.sources.iter().filter(|f| ours(&f.path));
    if !now.eq(then.cloned()) {
        return Ok(());
    }
    if good.exists() {
        std::fs::remove_dir_all(&good)?;
    }
    std::fs::rename(fresh.keep(), &good)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigHolder;
    use crate::config::testing::{Fixture, write};

    #[test]
    fn a_broken_file_starts_on_the_last_good_one_and_a_fix_takes_over() {
        let fixture = Fixture::valid();
        let bot = Fixture::bot_toml_path(fixture.path());
        let config = fixture.sources().config;
        let (good_bot, good_config) = (
            Fixture::bot_toml_text(),
            Fixture::config_text("chat-a", "medium"),
        );
        ConfigHolder::start(&fixture.options()).unwrap();

        let broken = [
            (&bot, good_bot.replace("\"chat\"", "\"gone\"")),
            (&bot, "name = ".to_owned()),
            (&config, Fixture::config_text("chat-b", "ultra")),
            (&config, "[model".to_owned()),
        ];
        for (path, text) in broken {
            write(path, &text);
            let holder = ConfigHolder::start(&fixture.options()).unwrap();
            assert_eq!(holder.current().model.model, "chat-a", "{text}");
            let warned = holder.warnings();
            assert!(
                warned.iter().any(|w| w.message.contains("上一份好的配置")),
                "{warned:?}"
            );
            assert!(!holder.changed_since(), "同一份坏的不每秒再报");
            assert!(holder.reload().is_err(), "坏的那份仍然不装：{text}");

            write(&bot, &good_bot);
            write(&config, &good_config.replace("chat-a", "chat-c"));
            holder.reload().unwrap();
            assert_eq!(holder.current().model.model, "chat-c");
            assert!(holder.warnings().is_empty(), "{:?}", holder.warnings());
            write(&config, &good_config);
            holder.reload().unwrap();
        }
    }

    #[test]
    fn without_a_good_one_the_error_is_about_the_file_itself() {
        let fixture = Fixture::valid();
        let config = fixture.sources().config;
        write(&config, "[model");
        let error = ConfigHolder::start(&fixture.options()).unwrap_err();
        assert!(
            error.to_string().contains(&*config.to_string_lossy()),
            "{error}"
        );
    }

    #[test]
    fn no_key_is_kept() {
        let fixture = Fixture::valid();
        ConfigHolder::start(&fixture.options()).unwrap();
        let kept = dir(fixture.path());
        let mut names: Vec<_> = std::fs::read_dir(&kept)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["bots", "config.toml"]);
    }
}

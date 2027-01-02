//! 进程内唯一的 `Arc<ConfigSnapshot>` 与它的热重载（§3、§13.2）。
//!
//! 四步流程（§3）在这里各占一段：重新解析成**完整的**新快照并跑与配置校验接口
//! **相同**的校验 → 任何错误就原样保留旧快照 → 通过则 arc-swap 原子替换并报告差异
//! （只出键名）→ 只在启动时生效的那几个键单列出来。
//!
//! 触发方式（mtime 轮询、`SIGHUP`、`POST /v1/config/reload`）不在这里：它们是 Gateway 的
//! 事，这里只提供两个入口——[`ConfigHolder::changed_since`] 和
//! [`ConfigHolder::reload`]。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use jiff::Timestamp;
use komo_kernel::protocol::config::{ConfigIssue, ConfigSnapshot, KeyPath, SourceFile};

use super::env::EnvStore;
use super::error::ConfigError;
use super::file::Sources;
use super::{LoadOptions, Loaded, check_candidate, last_good, load_config};
use komo_llm::{EffortCapabilities, Secrets};

/// 一次重载的结果。**只有键名**——值不进来，凭证更不进来（§3 第 3 步）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadReport {
    /// 变了的键。
    pub changed: Vec<KeyPath>,
    /// 其中**只在启动时生效**的那些：重载照常完成其余部分，然后明确报告它们需要
    /// `komo gateway restart`（§3 第 4 步）。
    pub start_only: Vec<KeyPath>,
    /// 校验通过但值得说的（例如某渠道 enabled 而 allow_from 为空）。
    pub warnings: Vec<ConfigIssue>,
    pub loaded_at: Timestamp,
}

impl ReloadReport {
    /// 给操作者看的一行话。
    pub fn summary(&self) -> String {
        if self.changed.is_empty() {
            return "配置已重载：没有键发生变化".to_string();
        }
        let mut text = format!(
            "配置已重载：{} 个键变化（{}）",
            self.changed.len(),
            self.changed
                .iter()
                .map(KeyPath::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
        if !self.start_only.is_empty() {
            text.push_str(&format!(
                "；以下键需要 `komo gateway restart` 才生效：{}",
                self.start_only
                    .iter()
                    .map(KeyPath::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        text
    }
}

/// 持有当前快照的那一个东西。
pub struct ConfigHolder {
    current: ArcSwap<Loaded>,
    /// 上一次**尝试**重载时三个文件的 mtime——不是上一次装上时的。校验不过的那一版
    /// 也算看过了：否则轮询每秒都会把同一份坏配置再报一遍，直到有人改文件。
    seen: Mutex<Vec<SourceFile>>,
    sources: Sources,
    home: PathBuf,
    caps: EffortCapabilities,
    /// Web 改配置时"读 → 比版本 → 写 → 重载"这一整段串行（§3「从 Web 改模型配置」）。
    /// 跨 `await`（重载要等渠道与 MCP），所以是 tokio 的锁。
    edit: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for ConfigHolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigHolder")
            .field("sources", &self.sources)
            .field("loaded_at", &self.current.load().snapshot.loaded_at)
            .finish()
    }
}

impl ConfigHolder {
    /// 解析、校验、装上。校验不过就一个快照都不装——**进程里没有"半装上"的配置**。
    pub fn load(options: &LoadOptions) -> Result<Self, ConfigError> {
        let loaded = load_config(options)?;
        Ok(Self::adopt(loaded, options.caps.clone()))
    }

    /// Gateway 启动用：文件坏了就拿上一份好的顶上，并从此留着每一份装上的。
    pub fn start(options: &LoadOptions) -> Result<Self, ConfigError> {
        match load_config(options) {
            Ok(loaded) => {
                let holder = Self::adopt(loaded, options.caps.clone());
                last_good::keep(&holder.home, &holder.sources, &holder.current());
                Ok(holder)
            }
            Err(error) => {
                let loaded = last_good::fall_back(options, error)?;
                Ok(Self::adopt(loaded, options.caps.clone()))
            }
        }
    }

    /// 已经有一份加载结果时（测试、或者启动时已经加载过一次）。
    pub fn adopt(loaded: Loaded, caps: EffortCapabilities) -> Self {
        let home = loaded.home.clone();
        let mut sources = loaded.sources.clone();
        sources.bots_dir = loaded.snapshot.start_only.data_dir.join("bots");
        let seen = Mutex::new(loaded.snapshot.sources.clone());
        ConfigHolder {
            current: ArcSwap::from(Arc::new(loaded)),
            seen,
            sources,
            home,
            caps,
            edit: tokio::sync::Mutex::new(()),
        }
    }

    /// 校验 effort 用的那张声明表：加载与重载校验用的是它，`task` 的 `prepare` 也用它。
    pub fn caps(&self) -> &EffortCapabilities {
        &self.caps
    }

    /// 当前快照。**按用途读当前快照、不缓存**（§3 第 2 步）。
    pub fn current(&self) -> Arc<ConfigSnapshot> {
        Arc::clone(&self.current.load().snapshot)
    }

    /// 写代码的任务的沙箱（`docs/sandbox.md`），设置每次现读。
    pub fn jails(self: &Arc<Self>) -> komo_tools::jail::Jails {
        let config = Arc::clone(self);
        komo_tools::jail::Jails::new(move || {
            let snapshot = config.current();
            komo_tools::jail::JailSettings {
                enabled: snapshot.execution.task_sandbox,
                data_dir: snapshot.start_only.data_dir.clone(),
                memory_mib: snapshot.execution.task_memory_mib,
                cpus: snapshot.execution.task_cpus,
            }
        })
    }

    /// 当前凭证。值只在这里，快照里只有指纹。
    pub fn secrets(&self) -> Arc<Secrets> {
        Arc::clone(&self.current.load().secrets)
    }

    /// 当前这份配置装上时留下的警告。
    pub fn warnings(&self) -> Vec<ConfigIssue> {
        self.current.load().issues.clone()
    }

    pub fn sources(&self) -> &Sources {
        &self.sources
    }

    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    /// 来源文件的 mtime 和上一次重载（成功或失败）时看到的不一样吗。
    ///
    /// Gateway 每秒调一次它（§3：mtime 轮询，不引入 inotify）。文件**消失**也算变化：
    /// 删掉 .env 是一次真实的配置改动。
    pub fn changed_since(&self) -> bool {
        let recorded = self.seen.lock().expect("锁没中毒");
        let now = self.sources.stamps();
        if recorded.len() != now.len() {
            return true;
        }
        now.iter().any(|fresh| {
            !recorded
                .iter()
                .any(|old| old.path == fresh.path && old.mtime == fresh.mtime)
        })
    }

    /// 改配置文件的那把锁：拿着它读、比版本、写、重载。
    pub fn edit_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.edit
    }

    fn env(&self) -> EnvStore {
        EnvStore::new(&self.home, &self.sources)
    }

    /// 把 `.env` 里写着的密钥加密收走，只由 Gateway 调；返回收没收。
    pub fn import_env(&self) -> std::io::Result<bool> {
        if !self.env().import()? {
            return Ok(false);
        }
        tracing::info!(".env 里的密钥已经加密存好，不再留明文");
        // 是自己动的文件，不算「有人改了配置」。
        let ours = [&self.sources.env, &self.sources.sealed];
        let mut seen = self.seen.lock().expect("锁没中毒");
        seen.retain(|file| !ours.contains(&&file.path));
        let fresh = self.sources.stamps().into_iter();
        seen.extend(fresh.filter(|file| ours.contains(&&file.path)));
        Ok(true)
    }

    /// 同 [`Self::import_env`]，收不走就先用着明文的那份，不耽误启动与重载。
    pub fn try_import_env(&self) -> bool {
        self.import_env().unwrap_or_else(|error| {
            tracing::warn!(%error, ".env 里的密钥没能加密收走，照旧读明文");
            false
        })
    }

    /// `config.toml` 的原文，和 Komo 自己用的密钥（`.env` 格式的明文，没有就是空串）。
    pub fn read_texts(&self) -> std::io::Result<(String, String)> {
        let config = std::fs::read_to_string(&self.sources.config)?;
        Ok((config, self.env().read()?.text))
    }

    /// 还没落盘的两份文本走一遍加载时的解析 + 校验。
    pub fn check_texts(
        &self,
        config_text: &str,
        env_text: &str,
    ) -> Result<Vec<ConfigIssue>, ConfigError> {
        check_candidate(&self.home, config_text, Some(env_text), &self.caps)
    }

    /// 原子地写回（给了才写）：同目录临时文件 → fsync → rename → fsync 目录。`config.toml` 保留原来的
    /// 权限；密钥加密写进 `env.sealed`。
    pub fn write_texts(
        &self,
        config_text: Option<&str>,
        env_text: Option<&str>,
    ) -> std::io::Result<()> {
        if let Some(text) = config_text {
            write_atomic(&self.sources.config, text, None)?;
        }
        if let Some(text) = env_text {
            self.env().write(text)?;
        }
        Ok(())
    }

    /// §3 的四步。**任何错误 → 旧快照原样保留**。
    pub fn reload(&self) -> Result<ReloadReport, ConfigError> {
        let options = LoadOptions {
            home: Some(self.home.clone()),
            caps: self.caps.clone(),
        };
        *self.seen.lock().expect("锁没中毒") = self.sources.stamps();
        // 解析 + 校验。失败就直接返回——`current` 一个字节都没动。
        let next = load_config(&options)?;

        let previous = self.current.load_full();
        let lost = super::validate::lost_credentials(&previous.snapshot, &next.snapshot);
        if !lost.is_empty() {
            return Err(ConfigError::Invalid { issues: lost });
        }
        let changed = previous.snapshot.diff(&next.snapshot);
        let start_only = previous.snapshot.start_only_changes(&next.snapshot);
        let report = ReloadReport {
            changed,
            start_only,
            warnings: next.issues.clone(),
            loaded_at: next.snapshot.loaded_at,
        };

        last_good::keep(&self.home, &self.sources, &next.snapshot);
        // 原子替换。
        self.current.store(Arc::new(next));
        Ok(report)
    }
}

pub(crate) fn write_atomic(
    path: &std::path::Path,
    text: &str,
    mode: Option<u32>,
) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match mode {
            Some(mode) => mode,
            None => std::fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644),
        };
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::testing::{Fixture, write};

    #[test]
    fn a_broken_edit_leaves_the_old_snapshot_in_place() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let before = holder.current();
        assert_eq!(before.model.model, "chat-a");

        write(
            &fixture.sources().config,
            &Fixture::config_text("chat-b", "ultra"),
        );
        let error = holder.reload().unwrap_err();
        assert!(!error.issues().is_empty(), "{error}");

        let after = holder.current();
        assert_eq!(after.model.model, "chat-a", "旧快照原样保留");
        assert_eq!(after.loaded_at, before.loaded_at);
    }

    #[test]
    fn edited_texts_are_checked_before_they_touch_the_disk() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let (config, env) = holder.read_texts().unwrap();

        let broken = Fixture::config_text("chat-b", "ultra");
        assert!(
            holder.check_texts(&broken, &env).is_err(),
            "坏的那份过不了校验"
        );
        assert_eq!(holder.read_texts().unwrap().0, config, "校验不碰文件");

        let good = Fixture::config_text("chat-b", "high");
        holder.check_texts(&good, &env).unwrap();
        let env_next = format!("{env}EXTRA_API_KEY='k'\n");
        holder.write_texts(Some(&good), Some(&env_next)).unwrap();
        holder.reload().unwrap();
        assert_eq!(holder.current().model.model, "chat-b");
        assert_eq!(holder.read_texts().unwrap().1, env_next);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&fixture.sources().env)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, ".env 写回后仍只有本人可读");
        }
    }

    #[test]
    fn a_good_edit_swaps_the_snapshot_and_reports_key_names_only() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        write(
            &fixture.sources().config,
            &Fixture::config_text("chat-b", "high"),
        );

        let report = holder.reload().unwrap();
        assert_eq!(holder.current().model.model, "chat-b");
        assert!(
            report
                .changed
                .iter()
                .any(|k| k.as_str() == "model.model" || k.as_str() == "model.effort"),
            "{report:?}"
        );
        for key in &report.changed {
            assert!(!key.as_str().contains("chat-b"), "diff 只出键名：{key}");
            assert!(!key.as_str().contains("high"), "diff 只出键名：{key}");
        }
    }

    #[test]
    fn changing_the_telemetry_endpoint_is_reported_as_needing_a_restart() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let mut text = Fixture::config_text("chat-a", "medium");
        text.push_str("\n[telemetry]\notlp_endpoint = \"http://127.0.0.1:4318\"\n");
        write(&fixture.sources().config, &text);

        let report = holder.reload().unwrap();
        assert_eq!(
            report.start_only,
            vec![KeyPath::new("start_only.otlp_endpoint")],
            "{report:?}"
        );
        assert!(report.summary().contains("komo gateway restart"));
    }

    #[test]
    fn a_start_only_key_is_reported_on_its_own() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let mut text = Fixture::config_text("chat-a", "medium");
        text.push_str("\n[gateway]\nlisten = \"127.0.0.1:7788\"\n");
        write(&fixture.sources().config, &text);

        let report = holder.reload().unwrap();
        assert_eq!(
            report.start_only,
            vec![KeyPath::new("start_only.listen")],
            "{report:?}"
        );
        assert!(
            report.summary().contains("komo gateway restart"),
            "{}",
            report.summary()
        );
        // 其余部分照常完成：新的监听地址确实装进了快照，只是要重启才生效。
        assert_eq!(holder.current().start_only.listen, "127.0.0.1:7788");
    }

    #[test]
    fn mtimes_are_what_changed_since_compares() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        assert!(!holder.changed_since());

        // 换一份 mtime 明显不同的内容。
        let path = fixture.sources().config.clone();
        let text = Fixture::config_text("chat-a", "medium");
        write(&path, &format!("{text}\n# touched\n"));
        filetime_bump(&path);
        assert!(holder.changed_since());

        holder.reload().unwrap();
        assert!(!holder.changed_since(), "装上之后就不再是「改了但没装上」");
    }

    #[test]
    fn a_failed_reload_is_not_reported_again_until_the_file_changes_again() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let path = fixture.sources().config.clone();
        write(&path, &Fixture::config_text("chat-b", "ultra"));
        filetime_bump(&path);
        assert!(holder.changed_since());

        holder.reload().unwrap_err();
        assert!(
            !holder.changed_since(),
            "坏配置看过一次就够了，不该每秒再报一遍"
        );

        write(&path, &Fixture::config_text("chat-b", "high"));
        filetime_bump(&path);
        filetime_bump(&path);
        assert!(holder.changed_since(), "文件再改才算新的变化");
        holder.reload().unwrap();
        assert!(!holder.changed_since());
    }

    #[test]
    fn a_reload_that_changes_nothing_is_a_noop_report() {
        let fixture = Fixture::valid();
        let holder = fixture.holder();
        let report = holder.reload().unwrap();
        assert!(report.changed.is_empty(), "{report:?}");
        assert!(report.summary().contains("没有键发生变化"));
    }

    /// 文件系统的 mtime 分辨率可能粗到一秒；把 mtime 明确往前推，测的是比对逻辑而不
    /// 是时钟精度。
    fn filetime_bump(path: &std::path::Path) {
        let metadata = std::fs::metadata(path).unwrap();
        let later = metadata.modified().unwrap() + std::time::Duration::from_secs(5);
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(later).unwrap();
    }
}

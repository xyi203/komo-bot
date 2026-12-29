//! 保险库（`docs/vault.md`）：给 Bot 用的密钥。这里是规则：名字怎么起、谁能用、要遮哪些值；
//! 加密和文件在 `komo_store::vault`，一个会话此刻能用哪些在 [`crate::chat::agent_env::secrets`]。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use jiff::Timestamp;
use komo_kernel::protocol::http::{ErrorCode, VaultPutRequest, VaultResponse, VaultSecret};
use komo_llm::Secrets;
use komo_store::vault::{Entry, VaultError, VaultFile};
use komo_tools::vault::Masker;

use crate::error::{OperationError, OperationResult};

/// 比这短的值遮起来会误伤普通输出，也不像密钥。
const MIN_VALUE: usize = 8;
/// 一条命令的全部环境变量加参数有系统上限，单个值留得宽松但不能没有边。
const MAX_VALUE: usize = 32 * 1024;
const MAX_NAME: usize = 64;
const MAX_NOTE_CHARS: usize = 200;
/// 换掉它们会改变命令本身怎么跑，或者冒充 Komo 给命令的身份。
const RESERVED: &[&str] = &[
    "PATH",
    "HOME",
    "SHELL",
    "USER",
    "LOGNAME",
    "PWD",
    "OLDPWD",
    "TMPDIR",
    "LANG",
    "TZ",
    "IFS",
    "ENV",
    "TERM",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];
const RESERVED_PREFIXES: &[&str] = &["KOMO_", "LD_", "DYLD_", "BASH_", "LC_", "GIT_CONFIG"];

pub struct Vault {
    /// `Err` = 文件读不懂：照常启动，读写都报这个原因，不把它盖掉。
    file: Result<VaultFile, String>,
    /// Komo 自己用的密钥里要遮的。Bot 不能点名用它们，只是同样不许露出来。
    service: RwLock<Vec<(String, String)>>,
    masker: RwLock<Arc<Masker>>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault").finish_non_exhaustive()
    }
}

impl Vault {
    pub fn open(data_dir: &Path, key_dir: Option<PathBuf>) -> Self {
        let file = match key_dir {
            Some(key_dir) => VaultFile::open(data_dir, &key_dir).map_err(|error| error.to_string()),
            None => Err("找不到家目录，没有地方放解锁用的钥匙；设 KOMO_VAULT_KEY_DIR".into()),
        };
        if let Err(reason) = &file {
            tracing::error!(%reason, "保险库打不开，用不了密钥");
        }
        let vault = Self {
            file,
            service: RwLock::default(),
            masker: RwLock::default(),
        };
        vault.refresh();
        vault
    }

    fn file(&self) -> OperationResult<&VaultFile> {
        self.file.as_ref().map_err(|reason| {
            OperationError::new(ErrorCode::Internal, format!("保险库打不开：{reason}"))
        })
    }

    fn refresh(&self) {
        let mut values = self
            .file
            .as_ref()
            .map(VaultFile::values)
            .unwrap_or_default();
        values.extend(self.service.read().expect("服务密钥").iter().cloned());
        *self.masker.write().expect("遮挡表") = Arc::new(Masker::new(&values));
    }

    /// 配置装上时调：Komo 自己用的密钥从此也遮。
    pub fn mask_service(&self, secrets: &Secrets) {
        let values = secrets
            .names()
            .filter_map(|name| Some((name.to_owned(), secrets.get(name)?.to_owned())))
            .filter(|(_, value)| value.trim().len() >= MIN_VALUE && !is_plain_address(value))
            .collect();
        *self.service.write().expect("服务密钥") = values;
        self.refresh();
    }

    /// 此刻要遮的全部值。
    pub fn masker(&self) -> Arc<Masker> {
        Arc::clone(&self.masker.read().expect("遮挡表"))
    }

    pub fn entries(&self) -> OperationResult<Vec<Entry>> {
        Ok(self.file()?.list())
    }

    pub fn value(&self, name: &str) -> Option<String> {
        self.file.as_ref().ok()?.value(name)
    }

    pub fn list(&self) -> OperationResult<VaultResponse> {
        Ok(respond(self.entries()?))
    }

    /// 存一条；`bots` 里的 id 由调用方核对过。
    pub fn put(
        &self,
        name: &str,
        request: VaultPutRequest,
        now: Timestamp,
    ) -> OperationResult<VaultResponse> {
        let file = self.file()?;
        check_name(name)?;
        let value = request.value.map(clean_value).transpose()?;
        let known = file.list().into_iter().find(|entry| entry.name == name);
        let (old_note, old_bots) = known
            .map(|entry| (entry.note, entry.bots))
            .unwrap_or_default();
        let note = match request.note {
            Some(note) => clean_note(&note, value.as_deref().or(file.value(name).as_deref()))?,
            None => old_note,
        };
        let bots = match request.bots {
            Some(bots) => Some(bots).filter(|bots| !bots.is_empty()),
            None => old_bots,
        };
        if !file
            .put(name, value.as_deref(), &note, bots, now)
            .map_err(failed)?
        {
            return Err(OperationError::invalid(format!(
                "保险库里还没有 {name}，要填密钥"
            )));
        }
        self.refresh();
        self.list()
    }

    pub fn remove(&self, name: &str) -> OperationResult<VaultResponse> {
        if !self.file()?.remove(name).map_err(failed)? {
            return Err(OperationError::not_found(format!("保险库里的 {name}")));
        }
        self.refresh();
        self.list()
    }
}

pub(crate) fn respond(entries: Vec<Entry>) -> VaultResponse {
    VaultResponse {
        secrets: entries
            .into_iter()
            .map(|entry| VaultSecret {
                name: entry.name,
                note: entry.note,
                bots: entry.bots.unwrap_or_default(),
                updated_at: entry.updated_at,
                sealed: entry.sealed,
            })
            .collect(),
    }
}

/// `.env` 里也放服务地址。只有主机和端口的不是秘密，遮了反而看不懂输出。
fn is_plain_address(value: &str) -> bool {
    let value = value.trim();
    ["http://", "https://"]
        .iter()
        .find_map(|scheme| value.strip_prefix(scheme))
        .is_some_and(|rest| !rest.trim_end_matches('/').contains(['/', '@', '?', '#']))
}

fn failed(error: VaultError) -> OperationError {
    OperationError::new(ErrorCode::Internal, format!("保险库没写成：{error}"))
}

pub(crate) fn check_name(name: &str) -> OperationResult<()> {
    let mut bytes = name.bytes();
    let shaped = bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && name.len() <= MAX_NAME;
    if !shaped {
        return Err(OperationError::invalid(format!(
            "名字只能用字母、数字和下划线，不以数字开头，最多 {MAX_NAME} 个字符，如 GITHUB_TOKEN"
        )));
    }
    let upper = name.to_ascii_uppercase();
    if RESERVED.contains(&upper.as_str())
        || RESERVED_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
    {
        return Err(OperationError::invalid(format!(
            "{name} 是系统或 Komo 自己用的名字，换一个"
        )));
    }
    Ok(())
}

/// 粘贴时带进来的首尾空白去掉；多行的（私钥文件）留一个末尾换行，有些程序少了它不认。
fn clean_value(value: String) -> OperationResult<String> {
    let mut value = value.replace("\r\n", "\n").trim().to_owned();
    if value.contains('\n') {
        value.push('\n');
    }
    if value.contains('\0') {
        return Err(OperationError::invalid("密钥里有不能用的字符"));
    }
    if value.len() < MIN_VALUE {
        return Err(OperationError::invalid(format!(
            "密钥至少 {MIN_VALUE} 个字符：太短的没法在输出里可靠地遮掉"
        )));
    }
    if value.len() > MAX_VALUE {
        return Err(OperationError::invalid(format!(
            "密钥最多 {} KB",
            MAX_VALUE / 1024
        )));
    }
    Ok(value)
}

/// 说明是给 Bot 看的，所以不能把密钥本身写进去。
fn clean_note(note: &str, value: Option<&str>) -> OperationResult<String> {
    let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(OperationError::invalid(format!(
            "说明最多 {MAX_NOTE_CHARS} 个字"
        )));
    }
    if value.is_some_and(|value| note.contains(value.trim_end())) {
        return Err(OperationError::invalid(
            "说明里有密钥本身：说明 Bot 看得到，别写在这里",
        ));
    }
    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(dir: &Path) -> Vault {
        Vault::open(dir, Some(dir.join("home/.config/komo")))
    }

    fn request(value: &str) -> VaultPutRequest {
        VaultPutRequest {
            value: Some(value.into()),
            ..Default::default()
        }
    }

    #[test]
    fn names_that_would_change_how_a_command_runs_are_refused() {
        for name in ["GITHUB_TOKEN", "_x", "npm_token2"] {
            check_name(name).unwrap();
        }
        for name in [
            "",
            "2FA",
            "A-B",
            "A B",
            "密钥",
            "PATH",
            "path",
            "LD_PRELOAD",
            "KOMO_HOME",
        ] {
            assert!(check_name(name).is_err(), "{name}");
        }
        assert!(check_name(&"A".repeat(65)).is_err());
    }

    #[test]
    fn omitted_fields_stay_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let now = Timestamp::UNIX_EPOCH;
        vault
            .put(
                "TOKEN",
                VaultPutRequest {
                    note: Some(" 发版\n用 ".into()),
                    bots: Some(vec!["b1".into()]),
                    ..request("  fake-0123456789\n")
                },
                now,
            )
            .unwrap();
        assert_eq!(vault.value("TOKEN").as_deref(), Some("fake-0123456789"));
        let listed = vault.put("TOKEN", request("fake-9876543210"), now).unwrap();
        assert_eq!(listed.secrets[0].note, "发版 用");
        assert_eq!(listed.secrets[0].bots, ["b1"]);
        let everyone = VaultPutRequest {
            bots: Some(vec![]),
            ..Default::default()
        };
        let listed = vault.put("TOKEN", everyone, now).unwrap();
        assert!(listed.secrets[0].bots.is_empty());
        assert_eq!(vault.value("TOKEN").as_deref(), Some("fake-9876543210"));
        assert!(vault.put("NEW", VaultPutRequest::default(), now).is_err());
    }

    #[test]
    fn a_value_is_masked_from_the_moment_it_is_saved_until_it_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        vault
            .put("TOKEN", request("fake-0123456789"), Timestamp::UNIX_EPOCH)
            .unwrap();
        assert_eq!(vault.masker().text("fake-0123456789"), "［TOKEN 已遮掉］");
        vault.remove("TOKEN").unwrap();
        assert!(vault.masker().is_empty());
        assert!(vault.remove("TOKEN").is_err());
    }

    /// Komo 自己用的也遮；太短的和只有主机的服务地址不遮。
    #[test]
    fn komos_own_keys_are_masked_but_plain_addresses_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let mut secrets = Secrets::default();
        for (name, value) in [
            ("OWN_TOKEN", "fake-0123456789"),
            ("HOOK_URL", "https://hooks.example.com/T0/fake"),
            ("HA_URL", "http://ha.example.com:8123/"),
            ("FLOOR", "0.3"),
        ] {
            secrets.insert(name, value);
        }
        vault.mask_service(&secrets);
        let masker = vault.masker();
        assert_eq!(masker.text("fake-0123456789"), "［OWN_TOKEN 已遮掉］");
        assert_eq!(
            masker.text("https://hooks.example.com/T0/fake"),
            "［HOOK_URL 已遮掉］"
        );
        let open = "http://ha.example.com:8123/ 0.3";
        assert_eq!(masker.text(open), open);
        assert!(
            vault.list().unwrap().secrets.is_empty(),
            "不进给 Bot 的清单"
        );
    }

    #[test]
    fn values_too_short_to_mask_and_notes_that_repeat_the_value_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let vault = vault(dir.path());
        let now = Timestamp::UNIX_EPOCH;
        assert!(vault.put("TOKEN", request(" 1234567 "), now).is_err());
        let leaky = VaultPutRequest {
            note: Some("值是 fake-0123456789".into()),
            ..request("fake-0123456789")
        };
        assert!(vault.put("TOKEN", leaky, now).is_err());
        assert!(vault.list().unwrap().secrets.is_empty());
    }

    /// 读不懂的文件不当成空的：启动照常，写也写不进去，原文件还在。
    #[test]
    fn a_broken_file_is_reported_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(komo_store::vault::VAULT_FILE);
        std::fs::write(&path, "坏的").unwrap();
        let vault = vault(dir.path());
        let put = vault.put("TOKEN", request("fake-0123456789"), Timestamp::UNIX_EPOCH);
        assert!(put.is_err() && vault.list().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "坏的");
    }
}

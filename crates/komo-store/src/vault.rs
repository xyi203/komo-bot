//! 保险库文件（`docs/vault.md` §2）：一把钥匙加密一批值，密文在数据目录，钥匙在数据目录外面。
//!
//! 两个文件分开放，备份、误传、别的程序读到数据目录时，拿到的只是密文。它挡不住以同一个用户身份跑的
//! 程序：那样两个文件都读得到。
//!
//! ```text
//! {data_dir}/vault.json         名字、说明、谁能用（明文）+ 每个值的密文，0600
//! {key_dir}/vault-<id>.key      32 字节钥匙，0600
//! ```
//!
//! 每个值记着是哪把钥匙加密的。钥匙文件丢了，那些值就打不开（[`Entry::sealed`] 为真），重新填一次会用
//! 新钥匙；清单照样列得出来，不挡启动。
//!
//! 写是"临时文件 → 同步 → 改名 → 同步目录"，写到一半断电还是旧的那一份。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use jiff::Timestamp;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

pub const VAULT_FILE: &str = "vault.json";
const VERSION: u32 = 1;
const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("{path}：{source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} 读不懂：{message}")]
    Malformed { path: PathBuf, message: String },
    #[error("加密没做成")]
    Crypto,
}

/// 清单里的一条。**没有值**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub note: String,
    /// 能用它的 Bot；`None` = 全部。
    pub bots: Option<Vec<String>>,
    pub updated_at: Timestamp,
    /// 打不开了：钥匙文件不在，或密文被改过。
    pub sealed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bots: Option<Vec<String>>,
    updated_at: Timestamp,
    /// 哪把钥匙加密的。
    key: String,
    /// base64(nonce ‖ 密文 ‖ 校验)。
    sealed: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    #[serde(default)]
    secrets: BTreeMap<String, Stored>,
}

#[derive(Default)]
struct State {
    document: Document,
    /// 解开的值。打不开的不在里面。
    open: BTreeMap<String, String>,
    /// 加密新值用的那把：文件里最近用过、还在的。
    key: Option<(String, [u8; KEY_LEN])>,
}

pub struct VaultFile {
    path: PathBuf,
    key_dir: PathBuf,
    state: Mutex<State>,
}

/// 只印在哪，不印值。
impl std::fmt::Debug for VaultFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultFile")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl VaultFile {
    /// 打开（文件不在就是空的，不建）。文件在但读不懂是错误：按空的开下去，下一次写就把它盖掉了。
    pub fn open(data_dir: &Path, key_dir: &Path) -> Result<Self, VaultError> {
        let path = data_dir.join(VAULT_FILE);
        let document = match std::fs::read(&path) {
            Ok(bytes) => parse(&path, &bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(source) => return Err(VaultError::Io { path, source }),
        };
        let mut state = State {
            document,
            ..State::default()
        };
        let mut newest = Timestamp::MIN;
        for (name, stored) in &state.document.secrets {
            let Some(key) = read_key(&key_file(key_dir, &stored.key)) else {
                continue;
            };
            let Some(value) = unseal(&key, name, &stored.sealed) else {
                continue;
            };
            state.open.insert(name.clone(), value);
            if stored.updated_at >= newest {
                newest = stored.updated_at;
                state.key = Some((stored.key.clone(), key));
            }
        }
        Ok(Self {
            path,
            key_dir: key_dir.to_path_buf(),
            state: Mutex::new(state),
        })
    }

    /// 按名字排好的清单。
    pub fn list(&self) -> Vec<Entry> {
        let state = self.state.lock().expect("保险库");
        state
            .document
            .secrets
            .iter()
            .map(|(name, stored)| Entry {
                name: name.clone(),
                note: stored.note.clone(),
                bots: stored.bots.clone(),
                updated_at: stored.updated_at,
                sealed: !state.open.contains_key(name),
            })
            .collect()
    }

    /// 全部打得开的（名字，值）。
    pub fn values(&self) -> Vec<(String, String)> {
        let state = self.state.lock().expect("保险库");
        state
            .open
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    pub fn value(&self, name: &str) -> Option<String> {
        self.state.lock().expect("保险库").open.get(name).cloned()
    }

    /// 存一条，同名的换掉。`value` 为 `None` 时只改说明和谁能用；那时还没有这一条就返回 `false`。
    pub fn put(
        &self,
        name: &str,
        value: Option<&str>,
        note: &str,
        bots: Option<Vec<String>>,
        now: Timestamp,
    ) -> Result<bool, VaultError> {
        let mut state = self.state.lock().expect("保险库");
        let mut document = state.document.clone();
        document.version = VERSION;
        let stored = match value {
            None => {
                let Some(stored) = document.secrets.get(name) else {
                    return Ok(false);
                };
                Stored {
                    note: note.to_owned(),
                    bots,
                    ..stored.clone()
                }
            }
            Some(value) => {
                // 钥匙文件在开着的时候被删掉：照旧用它加密，重启后就打不开了。
                let key = match &state.key {
                    Some((id, key)) if key_file(&self.key_dir, id).is_file() => (id.clone(), *key),
                    _ => new_key(&self.key_dir)?,
                };
                let sealed = seal(&key.1, name, value)?;
                let id = key.0.clone();
                state.key = Some(key);
                Stored {
                    note: note.to_owned(),
                    bots,
                    updated_at: now,
                    key: id,
                    sealed,
                }
            }
        };
        document.secrets.insert(name.to_owned(), stored);
        self.write(&document)?;
        state.document = document;
        if let Some(value) = value {
            state.open.insert(name.to_owned(), value.to_owned());
        }
        Ok(true)
    }

    /// 删掉一条；本来就没有返回 `false`。
    pub fn remove(&self, name: &str) -> Result<bool, VaultError> {
        let mut state = self.state.lock().expect("保险库");
        let mut document = state.document.clone();
        if document.secrets.remove(name).is_none() {
            return Ok(false);
        }
        self.write(&document)?;
        state.document = document;
        state.open.remove(name);
        Ok(true)
    }

    fn write(&self, document: &Document) -> Result<(), VaultError> {
        let bytes = serde_json::to_vec_pretty(document).expect("保险库文件可序列化");
        write_private(&self.path, &bytes)
    }
}

pub(crate) fn new_key(key_dir: &Path) -> Result<(String, [u8; KEY_LEN]), VaultError> {
    let random = SystemRandom::new();
    let mut key = [0u8; KEY_LEN];
    let mut id = [0u8; 6];
    random.fill(&mut key).map_err(|_| VaultError::Crypto)?;
    random.fill(&mut id).map_err(|_| VaultError::Crypto)?;
    let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
    create_private_dir(key_dir)?;
    write_private(&key_file(key_dir, &id), &key)?;
    Ok((id, key))
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Document, VaultError> {
    let malformed = |message: String| VaultError::Malformed {
        path: path.to_path_buf(),
        message,
    };
    let document: Document =
        serde_json::from_slice(bytes).map_err(|error| malformed(error.to_string()))?;
    if document.version != VERSION {
        return Err(malformed(format!("版本 {} 不认识", document.version)));
    }
    Ok(document)
}

pub(crate) fn key_file(dir: &Path, id: &str) -> PathBuf {
    // `id` 来自文件：只留十六进制，拼不出别的路径。
    let id: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    dir.join(format!("vault-{id}.key"))
}

pub(crate) fn read_key(path: &Path) -> Option<[u8; KEY_LEN]> {
    std::fs::read(path).ok()?.try_into().ok()
}

fn cipher(key: &[u8; KEY_LEN]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("钥匙长度固定"))
}

/// 名字作为附加数据：把一条的密文挪到另一个名字下面解不开。
pub(crate) fn seal(key: &[u8; KEY_LEN], name: &str, value: &str) -> Result<String, VaultError> {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| VaultError::Crypto)?;
    let mut data = value.as_bytes().to_vec();
    cipher(key)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(name.as_bytes()),
            &mut data,
        )
        .map_err(|_| VaultError::Crypto)?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&data);
    Ok(BASE64.encode(out))
}

pub(crate) fn unseal(key: &[u8; KEY_LEN], name: &str, sealed: &str) -> Option<String> {
    let bytes = BASE64.decode(sealed).ok()?;
    let (nonce, data) = bytes.split_first_chunk::<NONCE_LEN>()?;
    let mut data = data.to_vec();
    let plain = cipher(key)
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::from(name.as_bytes()),
            &mut data,
        )
        .ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

fn create_private_dir(dir: &Path) -> Result<(), VaultError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|source| VaultError::Io {
        path: dir.to_path_buf(),
        source,
    })
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    let failed = |source| VaultError::Io {
        path: path.to_path_buf(),
        source,
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    let temp = path.with_extension("tmp");
    // 上次写到一半留下的：权限可能不对，重新建。
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp).map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    std::fs::rename(&temp, path).map_err(failed)?;
    std::fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALUE: &str = "fake-secret-value-0123456789";

    struct Dirs {
        _root: tempfile::TempDir,
        data: PathBuf,
        keys: PathBuf,
    }

    fn dirs() -> Dirs {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        Dirs {
            data,
            keys: root.path().join("home/.config/komo"),
            _root: root,
        }
    }

    fn open(dirs: &Dirs) -> VaultFile {
        VaultFile::open(&dirs.data, &dirs.keys).unwrap()
    }

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    #[test]
    fn values_survive_reopening_and_never_touch_the_disk_in_clear() {
        let dirs = dirs();
        let vault = open(&dirs);
        assert!(!dirs.data.join(VAULT_FILE).exists(), "只打开不落盘");
        vault
            .put(
                "TOKEN",
                Some(VALUE),
                "发版用",
                Some(vec!["b1".into()]),
                at(1),
            )
            .unwrap();

        let vault = open(&dirs);
        assert_eq!(vault.value("TOKEN").as_deref(), Some(VALUE));
        let entry = &vault.list()[0];
        assert_eq!(entry.note, "发版用");
        assert_eq!(entry.bots, Some(vec!["b1".to_owned()]));
        assert!(!entry.sealed);
        let text = std::fs::read_to_string(dirs.data.join(VAULT_FILE)).unwrap();
        assert!(!text.contains(VALUE));
        assert!(!format!("{vault:?}").contains(VALUE));
    }

    #[cfg(unix)]
    #[test]
    fn both_files_are_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dirs = dirs();
        open(&dirs)
            .put("TOKEN", Some(VALUE), "", None, at(1))
            .unwrap();
        let key = std::fs::read_dir(&dirs.keys)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        for file in [dirs.data.join(VAULT_FILE), key] {
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{}", file.display());
        }
    }

    /// 数据目录搬到别处而钥匙没带：看得出要重填，重填之后就好了。
    #[test]
    fn a_lost_key_seals_the_entries_until_they_are_entered_again() {
        let dirs = dirs();
        let vault = open(&dirs);
        vault.put("A", Some(VALUE), "甲", None, at(1)).unwrap();
        vault.put("B", Some(VALUE), "乙", None, at(2)).unwrap();
        std::fs::remove_dir_all(&dirs.keys).unwrap();

        let vault = open(&dirs);
        assert!(vault.list().iter().all(|entry| entry.sealed));
        assert_eq!(vault.value("A"), None);
        vault
            .put("A", Some("another-value"), "甲", None, at(3))
            .unwrap();

        let vault = open(&dirs);
        let sealed: Vec<bool> = vault.list().iter().map(|entry| entry.sealed).collect();
        assert_eq!(sealed, [false, true]);
        assert_eq!(vault.value("A").as_deref(), Some("another-value"));
    }

    #[test]
    fn a_key_deleted_while_running_is_replaced_before_the_next_write() {
        let dirs = dirs();
        let vault = open(&dirs);
        vault.put("A", Some(VALUE), "", None, at(1)).unwrap();
        std::fs::remove_dir_all(&dirs.keys).unwrap();
        vault.put("B", Some(VALUE), "", None, at(2)).unwrap();
        assert_eq!(open(&dirs).value("B").as_deref(), Some(VALUE));
    }

    #[test]
    fn a_value_moved_under_another_name_does_not_open() {
        let dirs = dirs();
        open(&dirs).put("A", Some(VALUE), "", None, at(1)).unwrap();
        let path = dirs.data.join(VAULT_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("\"A\"", "\"B\"")).unwrap();
        let vault = open(&dirs);
        assert_eq!(vault.value("B"), None);
        assert!(vault.list()[0].sealed);
    }

    #[test]
    fn editing_the_note_keeps_the_value() {
        let dirs = dirs();
        let vault = open(&dirs);
        assert!(!vault.put("A", None, "说明", None, at(1)).unwrap());
        vault.put("A", Some(VALUE), "旧", None, at(1)).unwrap();
        assert!(
            vault
                .put("A", None, "新", Some(vec!["b1".into()]), at(2))
                .unwrap()
        );
        let vault = open(&dirs);
        assert_eq!(vault.value("A").as_deref(), Some(VALUE));
        assert_eq!(vault.list()[0].note, "新");
        assert!(vault.remove("A").unwrap());
        assert!(!vault.remove("A").unwrap());
        assert!(open(&dirs).list().is_empty());
    }

    #[test]
    fn an_unreadable_file_is_an_error_instead_of_an_empty_vault() {
        let dirs = dirs();
        std::fs::write(dirs.data.join(VAULT_FILE), "{ 坏的").unwrap();
        assert!(matches!(
            VaultFile::open(&dirs.data, &dirs.keys),
            Err(VaultError::Malformed { .. })
        ));
    }
}

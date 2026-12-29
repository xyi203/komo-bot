//! 整份加密的一段文字（`docs/vault.md` §2）：Komo 自己用的密钥存在这里。加密方式、钥匙文件与保险库相同。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::vault::{VaultError, key_file, new_key, read_key, seal, unseal, write_private};

const VERSION: u32 = 1;
/// 算进校验：保险库里的密文挪到这里解不开，反过来也一样。
const LABEL: &str = "komo env";

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    /// 哪把钥匙加密的。
    key: String,
    sealed: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SealedError {
    #[error(transparent)]
    File(#[from] VaultError),
    #[error("{path} 打不开：钥匙 {key} 不在，或内容被改过")]
    Locked { path: PathBuf, key: PathBuf },
}

/// 解开的文字；文件不在是 `None`。
pub fn read(path: &Path, key_dir: &Path) -> Result<Option<String>, SealedError> {
    let Some(document) = document(path)? else {
        return Ok(None);
    };
    let key = key_file(key_dir, &document.key);
    read_key(&key)
        .and_then(|key| unseal(&key, LABEL, &document.sealed))
        .map(Some)
        .ok_or_else(|| SealedError::Locked {
            path: path.to_path_buf(),
            key,
        })
}

/// 加密写入，写完读回来核对。原来那份打不开时先挪到旁边：钥匙可能只是暂时不在。
pub fn write(path: &Path, key_dir: &Path, text: &str) -> Result<(), SealedError> {
    let (id, key) = match (read(path, key_dir), document(path)) {
        (Ok(Some(_)), Ok(Some(document))) => {
            let key = read_key(&key_file(key_dir, &document.key)).ok_or(VaultError::Crypto)?;
            (document.key, key)
        }
        (Ok(_), _) => new_key(key_dir)?,
        (Err(_), _) => {
            set_aside(path)?;
            new_key(key_dir)?
        }
    };
    let document = Document {
        version: VERSION,
        key: id,
        sealed: seal(&key, LABEL, text)?,
    };
    let bytes = serde_json::to_vec_pretty(&document).expect("密文文件可序列化");
    write_private(path, &bytes)?;
    if read(path, key_dir)?.as_deref() != Some(text) {
        return Err(VaultError::Crypto.into());
    }
    Ok(())
}

fn document(path: &Path) -> Result<Option<Document>, VaultError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(VaultError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let malformed = |message: String| VaultError::Malformed {
        path: path.to_path_buf(),
        message,
    };
    let document: Document =
        serde_json::from_slice(&bytes).map_err(|error| malformed(error.to_string()))?;
    if document.version != VERSION {
        return Err(malformed(format!("版本 {} 不认识", document.version)));
    }
    Ok(Some(document))
}

fn set_aside(path: &Path) -> Result<(), VaultError> {
    let aside = (1u32..)
        .map(|n| path.with_extension(format!("unreadable-{n}")))
        .find(|aside| !aside.exists())
        .expect("总有没用过的名字");
    std::fs::rename(path, &aside).map_err(|source| VaultError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "A='fake-secret-0123456789'\n";

    struct Dirs {
        root: tempfile::TempDir,
    }

    impl Dirs {
        fn new() -> Self {
            Self {
                root: tempfile::tempdir().unwrap(),
            }
        }
        fn file(&self) -> PathBuf {
            self.root.path().join("env.sealed")
        }
        fn keys(&self) -> PathBuf {
            self.root.path().join("keys")
        }
        fn read(&self) -> Result<Option<String>, SealedError> {
            read(&self.file(), &self.keys())
        }
        fn write(&self, text: &str) {
            write(&self.file(), &self.keys(), text).unwrap();
        }
    }

    #[test]
    fn the_text_comes_back_and_is_never_on_disk_in_clear() {
        let dirs = Dirs::new();
        assert_eq!(dirs.read().unwrap(), None);
        dirs.write(TEXT);
        assert_eq!(dirs.read().unwrap().as_deref(), Some(TEXT));
        let raw = std::fs::read_to_string(dirs.file()).unwrap();
        assert!(!raw.contains("fake-secret"), "{raw}");

        dirs.write("B='another'\n");
        assert_eq!(dirs.read().unwrap().as_deref(), Some("B='another'\n"));
        let keys = std::fs::read_dir(dirs.keys()).unwrap().count();
        assert_eq!(keys, 1, "改内容不换钥匙");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dirs.file()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// 钥匙只是暂时不在（盘没挂上）时，新写的一份不能把旧密文盖掉。
    #[test]
    fn writing_over_an_unreadable_file_keeps_the_old_one() {
        let dirs = Dirs::new();
        dirs.write(TEXT);
        let away = dirs.root.path().join("away");
        std::fs::rename(dirs.keys(), &away).unwrap();
        assert!(matches!(dirs.read(), Err(SealedError::Locked { .. })));

        dirs.write("B='another'\n");
        assert_eq!(dirs.read().unwrap().as_deref(), Some("B='another'\n"));
        let old = dirs.root.path().join("env.unreadable-1");
        assert_eq!(read(&old, &away).unwrap().as_deref(), Some(TEXT));
    }
}

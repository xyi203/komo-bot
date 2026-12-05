//! 六个基础工具（§4）与它们共用的那点东西。
//!
//! 搜索走 `rg`，HTTP 走命令；Git、构建、测试、HA 和记录查询都是这六个的
//! 组合，**不新增第七个**。
//!
//! `task` / `monitor` 是这条规则的例外，而且它们**不是第七个基础工具**：
//! 模型看不见任何新能力——任务会话用的还是这几个工具。它们是编排操作，不由工具执行
//! （见 [`task`]）。
//!
//! `komo` 也不是第七个：它不做事，是"komo 自己的状态"这一层（记忆、目标、定时任务、找会话、
//! 任务清单），在 Gateway 里执行、不经 shell（见 [`komo`]）。

pub mod bash;
pub mod codemode;
pub mod detach;
pub mod edit;
pub mod fusion;
pub mod komo;
pub mod mcp;
pub mod monitor;
pub mod paths;
pub mod process;
pub mod protect;
pub mod read;
pub mod resources;
pub mod rg;
pub mod task;
pub mod write;

use std::path::Path;
use std::time::SystemTime;

use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::tool::ToolError;
use serde::{Deserialize, Serialize};

pub use bash::BashTool;
pub use codemode::CodemodeTool;
pub use edit::EditTool;
pub use komo::KomoTool;
pub use mcp::McpTool;
pub use monitor::{MonitorStopTool, MonitorTool};
pub use read::ReadTool;
pub use rg::RgTool;
pub use task::TaskTool;
pub use write::WriteTool;

/// 一个文件的版本（§4：`read` 返回它，`write` / `edit` 覆盖时核对它）。
///
/// 内容哈希是权威，mtime 只是给人看的旁证：两台机器的时钟、复制文件的工具、编辑器
/// 的保存方式都能改 mtime 而不改内容，反过来也有一秒内改两次的情形。核对**只比
/// 哈希**。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersion {
    pub hash: ContentHash,
    /// Unix 毫秒。读不到就是 `None`——不编一个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<i64>,
    pub size: u64,
}

/// 交给模型看的版本串有几位（`read` / `write` 的抬头）。完整哈希 64 位，每次读都印一遍
/// 太占地方；核对时前缀够长就认（[`ExpectedVersion::matches`]）。
pub const SHOWN_VERSION_CHARS: usize = 12;
/// 前缀至少这么长才当版本认，再短就像是随手编的。
const MIN_VERSION_PREFIX: usize = 8;

impl FileVersion {
    /// 抬头里给模型看的那一截。
    pub fn shown(&self) -> &str {
        let hash = self.hash.as_str();
        &hash[..hash.len().min(SHOWN_VERSION_CHARS)]
    }

    pub fn of(bytes: &[u8], metadata: Option<&std::fs::Metadata>) -> Self {
        Self {
            hash: ContentHash::of_bytes(bytes),
            modified_ms: metadata.and_then(modified_ms),
            size: bytes.len() as u64,
        }
    }
}

fn modified_ms(metadata: &std::fs::Metadata) -> Option<i64> {
    let modified = metadata.modified().ok()?;
    match modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).ok(),
        Err(before) => i64::try_from(before.duration().as_millis())
            .ok()
            .map(|ms| -ms),
    }
}

/// 参数里给出的"预期版本"。
///
/// 两种写法都收：`read` 原样返回的那个对象，和只有哈希的那个串。让模型把读到的东西
/// 原样传回来是最不容易出错的那条路，而手写一个哈希串也应该能用。
///
/// 模型看得到的只有抬头里那一截（[`SHOWN_VERSION_CHARS`] 位）：2026-10-20 之前 `read`
/// 不印版本，覆盖写只能传 `{}` 或编一个串，64 次 `write` 里 4 次因此失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExpectedVersion {
    Hash(String),
    Full(FileVersion),
}

impl ExpectedVersion {
    pub fn hash(&self) -> ContentHash {
        match self {
            ExpectedVersion::Hash(raw) => ContentHash::from_raw(raw.clone()),
            ExpectedVersion::Full(version) => version.hash.clone(),
        }
    }

    /// 与磁盘上的版本对得上：完整哈希相等，或者是它一段够长的十六进制前缀。
    pub fn matches(&self, actual: &ContentHash) -> bool {
        let expected = self.hash();
        let expected = expected.as_str().trim();
        expected == actual.as_str()
            || (expected.len() >= MIN_VERSION_PREFIX
                && expected.bytes().all(|byte| byte.is_ascii_hexdigit())
                && actual.as_str().starts_with(&expected.to_ascii_lowercase()))
    }
}

/// 当前磁盘上这个文件的正文与版本。文件不存在 → `Ok(None)`。
pub fn current(path: &Path) -> Result<Option<(Vec<u8>, FileVersion)>, ToolError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let metadata = std::fs::metadata(path).ok();
            let version = FileVersion::of(&bytes, metadata.as_ref());
            Ok(Some((bytes, version)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolError::Failed {
            message: format!("读取 {} 失败：{error}", path.display()),
        }),
    }
}

/// 正文必须是 UTF-8——六个基础工具处理的是文本；二进制走 bash。
pub fn as_text(bytes: Vec<u8>, path: &Path) -> Result<String, ToolError> {
    String::from_utf8(bytes).map_err(|_| ToolError::InvalidArguments {
        message: format!(
            "{} 不是 UTF-8 文本；二进制内容请用 bash 处理",
            path.display()
        ),
    })
}

/// 解析工具参数，失败就是 [`ToolError::InvalidArguments`]——模型可以改了再来。
pub fn parse_args<T: serde::de::DeserializeOwned>(
    args: serde_json::Value,
    tool: &str,
) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|error| ToolError::InvalidArguments {
        message: format!("{tool} 的参数不合法：{error}"),
    })
}

/// 规范化后的参数：计划里存的是它、计划哈希算的也是它，所以它必须来自结构体而不是
/// 模型给的原始 JSON（多一个未知字段就会改哈希）。
pub fn normalized<T: Serialize>(args: &T) -> Result<serde_json::Value, ToolError> {
    serde_json::to_value(args).map_err(|error| ToolError::InvalidArguments {
        message: format!("参数无法规范化：{error}"),
    })
}

/// 同一目录下不会撞名的一个后缀。
///
/// 不用 `tempfile`：它在这个 crate 里是 **dev-dependency**（§13.4 的依赖清单），只在
/// 测试里有。进程 ID + 单调计数 + 纳秒在同一台机器上足够区分，而"同目录里的临时文件"
/// 本来就只需要和自己的其它写入区分开。
pub fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos() as u64);
    format!(
        "{}-{}-{nanos}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// 新 `operation_id` 的时间戳。
///
/// `Tool::prepare` 的签名里没有 [`Clock`](komo_kernel::traits::Clock)，而这个时间只
/// 用来让 ID 按生成顺序排，不参与任何判决（判决的 `now` 由 executor 从时钟取）。
pub fn plan_time() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

#[cfg(test)]
pub(crate) mod test_support {
    use komo_kernel::types::ids::{AttemptId, RunId, SessionId, ToolCallId};
    use komo_kernel::types::plan::PlanSource;
    use komo_kernel::types::tool::{CancelToken, ToolContext, WorkspaceRoot};
    use std::path::Path;

    /// 一个以 `dir` 为可写根和 cwd 的上下文。
    pub fn context(dir: &Path) -> ToolContext {
        context_with_cancel(dir, CancelToken::new())
    }

    pub fn context_with_cancel(dir: &Path, cancel: CancelToken) -> ToolContext {
        let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        ToolContext {
            session: SessionId::from_raw("sess-1"),
            run: RunId::from_raw("run-1"),
            input_run: Some(RunId::from_raw("run-1")),
            call: ToolCallId::from_raw("call-1"),
            attempt: AttemptId::from_raw("attempt-1"),
            source: PlanSource::Interactive {
                session: SessionId::from_raw("sess-1"),
            },
            cwd: real.clone(),
            mounts: Default::default(),
            roots: vec![WorkspaceRoot {
                path: real,
                writable: true,
                label: "workspace".into(),
            }],
            resumed: None,
            cancel,
            call_timeout: std::time::Duration::from_secs(
                komo_kernel::protocol::config::DEFAULT_CALL_TIMEOUT_SECS,
            ),
            detach_after: None,
            interjected: Default::default(),
            conversation: false,
            sandbox: Default::default(),
            look_around: false,
        }
    }

    /// 这次尝试的流式写入器。生产里由 `ToolOutputStore::begin` 开、executor 借给
    /// `execute`；测试里用内存替身。
    pub fn writer(ctx: &ToolContext) -> komo_kernel::test_support::MemOutputWriter {
        komo_kernel::test_support::MemOutputWriter::new(komo_kernel::types::refs::AttemptRef {
            session: ctx.session.clone(),
            run: ctx.run.clone(),
            call: ctx.call.clone(),
            attempt: ctx.attempt.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_the_content_hash_first() {
        let one = FileVersion::of(b"hello", None);
        let two = FileVersion::of(b"hello", None);
        assert_eq!(one, two);
        assert_ne!(one.hash, FileVersion::of(b"hello!", None).hash);
        assert_eq!(one.size, 5);
    }

    #[test]
    fn an_expected_version_reads_from_a_bare_hash_or_the_whole_object() {
        let bare: ExpectedVersion = serde_json::from_str("\"abc\"").unwrap();
        assert_eq!(bare.hash().as_str(), "abc");

        let full: ExpectedVersion =
            serde_json::from_str(r#"{"hash":"abc","size":5,"modified_ms":1}"#).unwrap();
        assert_eq!(full.hash().as_str(), "abc");
    }

    #[test]
    fn a_long_enough_hex_prefix_matches_the_version() {
        let actual = FileVersion::of(b"hello", None);
        let full = actual.hash.as_str().to_string();
        for expected in [
            full.clone(),
            actual.shown().to_string(),
            full[..8].to_uppercase(),
        ] {
            assert!(
                ExpectedVersion::Hash(expected.clone()).matches(&actual.hash),
                "{expected}"
            );
        }
        for expected in [full[..7].to_string(), "zzzzzzzzzzzz".into(), "".into()] {
            assert!(
                !ExpectedVersion::Hash(expected.clone()).matches(&actual.hash),
                "{expected}"
            );
        }
    }

    #[test]
    fn a_missing_file_is_not_an_error_it_is_an_absence() {
        let dir = tempfile::tempdir().unwrap();
        assert!(current(&dir.path().join("nope.txt")).unwrap().is_none());
    }

    #[test]
    fn binary_content_is_refused_with_a_usable_message() {
        let error = as_text(vec![0xff, 0xfe], Path::new("/tmp/x.bin")).unwrap_err();
        let ToolError::InvalidArguments { message } = &error else {
            panic!("{error:?}")
        };
        assert!(message.contains("bash"), "{message}");
    }
}

//! `artifact://` 只读入口：工具输出与会话产物的读回地址。
//!
//! 投影、嵌套调用的结果与压缩摘要把它印给模型，`read` 把它当路径读回；落在这个会话自己的
//! `tool-output/` 与 `artifacts/` 里。`skill://` 与 `tool://`（以及 `rg` 的搜索根）随 lean 阶段 6
//! 删除：skills 目录是普通路径，工具说明在 codemode 的 `describeTool` 里。
//!
//! ```text
//! artifact://files/<path…>                   → <会话>/artifacts/<path…>     （只读）
//! artifact://<run>/<call>/<attempt>/<file>   → <会话>/tool-output/…         （只读）
//! ```
//!
//! 解析（把 URI 变成真实目标）需要 I/O，落在 `komo-tools` 的 `read`；这里只放**语法与类型**，
//! 以及会话根那份纯数据（[`ResourceMounts`]）。

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::ids::{AttemptId, RunId, ToolCallId};

/// 工具输出的三个文件（`tool-output/<run>/<call>/<attempt>/`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFile {
    Stdout,
    Stderr,
    /// 命令转后台之后继续写的输出（stdout 与 stderr 按到达顺序混写）；转后台之前的
    /// 部分在 `Stdout` / `Stderr` 里，它们发布时已按哈希封口，不能再追加。
    Background,
    /// 落盘的那份 `output.json`（完整结果，投影出来的正文就是它的一个窗口）。
    Result,
}

impl OutputFile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Background => "background",
            Self::Result => "result",
        }
    }

    /// 在 `tool-output/` 里它对应哪个文件——**只有这一处拼文件名**，落盘与读回同源。
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout.txt",
            Self::Stderr => "stderr.txt",
            Self::Background => "background.log",
            Self::Result => "output.json",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "stdout" => Some(Self::Stdout),
            "stderr" => Some(Self::Stderr),
            "background" => Some(Self::Background),
            "result" => Some(Self::Result),
            _ => None,
        }
    }
}

/// 一个资源 URI。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceUri {
    /// `artifact://files/<path…>`：产物。
    ArtifactFile { path: String },
    /// `artifact://<run>/<call>/<attempt>/<stdout|stderr|background|result>`：工具输出。
    Output {
        run: RunId,
        call: ToolCallId,
        attempt: AttemptId,
        file: OutputFile,
    },
}

/// 解析资源 URI 时的失败。**看不懂就是错**：不做任何猜测性的补全（那不是宽容，是把
/// 一次越权尝试读成一次正常读取）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UriError {
    #[error("这不是一个资源 URI：{0}")]
    NotAResource(String),
    #[error("资源 URI 里有不认识的段：{0}")]
    UnknownPart(String),
    #[error("资源 URI 里不许有 `..` 或空段（那是想跳出挂载点）：{0}")]
    Traversal(String),
    #[error("资源 URI 缺了要读的那一段：{0}")]
    Missing(String),
    #[error("资源 URI 里的 {part} 不是合法标识：{value}")]
    BadId { part: &'static str, value: String },
}

/// `artifact://files` 之外，`artifact://` 的第一个段只可能是 `run`（工具输出）——
/// 而 run ID 是 UUID，`files` 永远不会撞上它。这个常量把这条约定写在一处。
const ARTIFACT_FILES: &str = "files";

impl ResourceUri {
    /// 解析模型给的那个字符串。
    ///
    /// 只认 `artifact://`；`scheme:` 与 `//` 之间不许有空白，
    /// 分段不许空、不许 `..`，路径段里的 `%` 不解释（本机路径本来就是字面量）。
    pub fn parse(raw: &str) -> Result<Self, UriError> {
        let raw = raw.trim();
        let (scheme, rest) = raw
            .split_once("://")
            .ok_or_else(|| UriError::NotAResource(raw.to_string()))?;
        if scheme.contains(char::is_whitespace) || scheme.is_empty() {
            return Err(UriError::NotAResource(raw.to_string()));
        }
        let segments = split_segments(rest).map_err(|()| UriError::Traversal(raw.to_string()))?;
        match scheme {
            "artifact" => parse_artifact(segments, raw),
            other => Err(UriError::NotAResource(format!("{other}://"))),
        }
    }

    /// 这个 scheme 是什么（日志与界面用）。
    pub fn scheme(&self) -> &'static str {
        "artifact"
    }

    /// 资源内部的那段相对路径（`artifact://files/b/c` 的 `b/c`）。
    ///
    /// **拼进真实路径之前必须再过一次 `..` 检查**：URI 可以是从旧日志或模型那边来的，
    /// 解析器只保证它自己解析过的那些段是干净的。
    pub fn relative_path(&self) -> Option<&str> {
        match self {
            Self::ArtifactFile { path } => Some(path),
            Self::Output { .. } => None,
        }
    }
}

fn split_segments(rest: &str) -> Result<Vec<&str>, ()> {
    if rest.is_empty() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(());
        }
        out.push(segment);
    }
    Ok(out)
}

fn join_path(segments: &[&str]) -> String {
    segments.join("/")
}

fn parse_artifact(segments: Vec<&str>, raw: &str) -> Result<ResourceUri, UriError> {
    match segments.as_slice() {
        [] => Err(UriError::Missing(format!(
            "{raw}：要指明是哪一份产物或工具输出"
        ))),
        [ARTIFACT_FILES] => Err(UriError::Missing(format!(
            "{raw}：`files/` 后面要给到具体的产物文件"
        ))),
        [ARTIFACT_FILES, path @ ..] => Ok(ResourceUri::ArtifactFile {
            path: join_path(path),
        }),
        [run, call, attempt, file] => {
            // 旧存储的三段是 UUID；新存储里是 `{conversation}/{工具任务}/{第几次尝试}`——十进制数字
            // （`tool-output/{conversation}/{task}/{attempt}/`）。数字不含路径分隔符，拼路径安全；
            // 其他不是 UUID 的仍然是 `BadId`。
            let digits =
                |raw: &str| !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit());
            let run = match RunId::parse(run) {
                Ok(id) => id,
                Err(_) if digits(run) => RunId::from_raw(*run),
                Err(_) => {
                    return Err(UriError::BadId {
                        part: "run",
                        value: (*run).to_string(),
                    });
                }
            };
            let call = match ToolCallId::parse(call) {
                Ok(id) => id,
                Err(_) if digits(call) => ToolCallId::from_raw(*call),
                Err(_) => {
                    return Err(UriError::BadId {
                        part: "call",
                        value: (*call).to_string(),
                    });
                }
            };
            let attempt = match AttemptId::parse(attempt) {
                Ok(id) => id,
                Err(_) if digits(attempt) => AttemptId::from_raw(*attempt),
                Err(_) => {
                    return Err(UriError::BadId {
                        part: "attempt",
                        value: (*attempt).to_string(),
                    });
                }
            };
            let file =
                OutputFile::parse(file).ok_or_else(|| UriError::UnknownPart(raw.to_string()))?;
            Ok(ResourceUri::Output {
                run,
                call,
                attempt,
                file,
            })
        }
        [first, ..] if *first != ARTIFACT_FILES => Err(UriError::UnknownPart(format!(
            "{raw}：`artifact://` 底下要么是 `files/<路径>`，要么是 `<run>/<call>/<attempt>/<stdout|stderr|background|result>`"
        ))),
        _ => Err(UriError::UnknownPart(raw.to_string())),
    }
}

impl fmt::Display for ResourceUri {
    /// **规范化**的拼法：界面、投影正文、日志用的是同一份，改一处就全改。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArtifactFile { path } => write!(f, "artifact://{ARTIFACT_FILES}/{path}"),
            Self::Output {
                run,
                call,
                attempt,
                file,
            } => write!(f, "artifact://{run}/{call}/{attempt}/{}", file.as_str()),
        }
    }
}

/// 执行计划触及的一个目标（§六）。
///
/// 序列化上**与改造前逐字兼容**：本地路径那条写成 `{"path": "…"}`，与旧的
/// `PlanTarget` 一模一样——所以旧计划的哈希不会因为多了资源这一维而变
/// （§八）。资源那条多出 `uri`（逻辑入口，界面与审计看它）与 `resolved`（计划那一刻
/// 解析出来的真实目标）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TargetRef {
    LocalPath {
        path: PathBuf,
    },
    Resource {
        uri: ResourceUri,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved: Option<PathBuf>,
    },
}

impl TargetRef {
    /// 本地路径目标。
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self::LocalPath { path: path.into() }
    }

    /// 资源目标；`resolved` = 计划那一刻解析出来的真实目标。
    pub fn resource(uri: ResourceUri, resolved: Option<PathBuf>) -> Self {
        Self::Resource { uri, resolved }
    }

    /// 解析出来的真实目标（规则匹配看它）。
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::LocalPath { path } => Some(path),
            Self::Resource { resolved, .. } => resolved.as_deref(),
        }
    }

    /// 逻辑资源入口（本地路径没有）。
    pub fn uri(&self) -> Option<&ResourceUri> {
        match self {
            Self::LocalPath { .. } => None,
            Self::Resource { uri, .. } => Some(uri),
        }
    }

    /// 没有磁盘目标的那一类。
    pub fn is_virtual(&self) -> bool {
        matches!(self, Self::Resource { resolved: None, .. })
    }
}

impl fmt::Display for TargetRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalPath { path } => write!(f, "{}", path.display()),
            // 界面要回答的是"读的是哪个**逻辑**资源"，所以印 URI；真实目标在它后面
            // 已经有了（`PlanTarget` 里），需要时由渲染方补。
            Self::Resource { uri, .. } => write!(f, "{uri}"),
        }
    }
}

impl From<PathBuf> for TargetRef {
    fn from(path: PathBuf) -> Self {
        Self::local(path)
    }
}

/// 读回 `artifact://` 要看的挂载点：这个会话自己的内容目录。
///
/// **纯数据**：由 Gateway 装配（来自这一次的 Session），随 [`crate::types::tool::ToolContext`]
/// 交给工具。解析本身在 `read`——它要做 I/O（链接解析），而 kernel 不做 I/O。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceMounts {
    /// 这个会话自己的内容目录（`<sessions>/<session>`）。
    pub session_root: Option<PathBuf>,
}

/// 会话相对路径（`artifacts/<run>/<path…>`）→ 它的资源入口（`artifact://files/…`）。
///
/// **落盘与投影共用这一处映射**：`body.artifacts` 里存的是会话相对路径，模型看到的那句
/// 引用是资源入口，两边各拼一次就会有一天对不上。拼出来的串**再过一次解析器**——`..`、
/// 空段这些校验因此不用在这里重写一遍。
pub fn artifact_uri(session_relative: &str) -> Option<ResourceUri> {
    let rest = session_relative.strip_prefix("artifacts/")?;
    ResourceUri::parse(&format!("artifact://{ARTIFACT_FILES}/{rest}")).ok()
}

/// 这个工具输出的三个文件在磁盘上的位置（`<session>/tool-output/<run>/<call>/<attempt>/…`）。
///
/// 落盘（`komo-store`）与读回（`artifact://`）都用它——两处各拼一次就会有一天对不上。
pub fn output_file_path(session_root: &Path, uri: &ResourceUri) -> Option<PathBuf> {
    let ResourceUri::Output {
        run,
        call,
        attempt,
        file,
    } = uri
    else {
        return None;
    };
    Some(
        session_root
            .join("tool-output")
            .join(run.as_str())
            .join(call.as_str())
            .join(attempt.as_str())
            .join(file.file_name()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(raw: &str) -> ResourceUri {
        let uri = ResourceUri::parse(raw).unwrap_or_else(|error| panic!("{raw}：{error}"));
        assert_eq!(uri.to_string(), raw, "规范化之后要逐字回到原样");
        uri
    }

    #[test]
    fn artifact_entries_parse_and_print_back_unchanged() {
        assert_eq!(
            round_trip("artifact://files/out/report.md"),
            ResourceUri::ArtifactFile {
                path: "out/report.md".into()
            }
        );

        // 工具输出那条：run / call / attempt 都是 UUID，id 要能解析。
        let run = RunId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308a");
        let call = ToolCallId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308b");
        let attempt = AttemptId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308c");
        let raw = format!("artifact://{run}/{call}/{attempt}/stdout");
        assert_eq!(
            ResourceUri::parse(&raw).unwrap(),
            ResourceUri::Output {
                run,
                call,
                attempt,
                file: OutputFile::Stdout
            }
        );
        assert_eq!(round_trip(&raw).to_string(), raw);
    }

    /// 越权的写法**当场**是错，不留给"拼进路径之后再说"。
    #[test]
    fn traversal_and_unknown_parts_are_refused() {
        for raw in [
            "artifact://files/../other-session/state.db",
            "artifact://files//b",
            "artifact://files/./b",
            "artifact://files/b/../../..",
        ] {
            assert!(
                matches!(ResourceUri::parse(raw), Err(UriError::Traversal(_))),
                "{raw} 该被判成越权"
            );
        }
        // 不是资源 URI 的东西照样是错——`read` 那侧先剥 scheme，轮不到这里。
        for raw in [
            "/etc/passwd",
            "http://example.com",
            "skill://review/SKILL.md",
            "tool://bash/schema",
            "artifact:/a/b",
            "file:///x",
        ] {
            assert!(
                ResourceUri::parse(raw).is_err(),
                "{raw} 不是资源 URI，不该解析成功"
            );
        }
        assert_eq!(
            round_trip("artifact://files/a/b/c/d/e"),
            ResourceUri::ArtifactFile {
                path: "a/b/c/d/e".into()
            },
            "产物那条就是一段路径，多深都行"
        );
        assert!(matches!(
            ResourceUri::parse("artifact://"),
            Err(UriError::Missing(_))
        ));
        assert!(matches!(
            ResourceUri::parse("artifact://files"),
            Err(UriError::Missing(_))
        ));
        assert!(matches!(
            ResourceUri::parse("artifact://not-a-uuid/x/y/stdout"),
            Err(UriError::BadId { part: "run", .. })
        ));
    }

    /// 新存储的工具输出入口是 `artifact://{conversation}/{工具任务}/{尝试}/result`（十进制数字，不是 UUID）：
    /// 投影印给模型的就是它，必须解析得回来；带路径成分的数字以外的东西仍然不收。
    #[test]
    fn a_durable_output_entry_with_decimal_ids_parses_back() {
        let uri = round_trip("artifact://3/9/1/result");
        assert!(matches!(uri, ResourceUri::Output { .. }));
        assert!(matches!(
            ResourceUri::parse("artifact://3/..%2f9/1/result"),
            Err(UriError::BadId { part: "call", .. })
        ));
        assert!(matches!(
            ResourceUri::parse("artifact://3/9/x1/result"),
            Err(UriError::BadId {
                part: "attempt",
                ..
            })
        ));
    }

    /// 本地路径那一条**与旧行逐字兼容**：旧计划里存的就是 `{"path": …}`。
    #[test]
    fn a_local_target_still_reads_and_writes_the_old_shape() {
        let old = serde_json::json!({
            "path": "/tmp/w/a.txt",
            "access": "read",
            "expected_version": null,
        });
        let target: TargetRef = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(target, TargetRef::local("/tmp/w/a.txt"));
        assert_eq!(target.path(), Some(Path::new("/tmp/w/a.txt")));
        assert!(target.uri().is_none());
        assert!(!target.is_virtual());

        let plan_target: crate::types::plan::PlanTarget =
            serde_json::from_value(old.clone()).unwrap();
        assert_eq!(plan_target.path(), Some(Path::new("/tmp/w/a.txt")));
        assert_eq!(
            serde_json::to_value(&plan_target).unwrap()["path"],
            serde_json::json!("/tmp/w/a.txt")
        );
    }

    /// 资源目标带着逻辑 URI 与解析出来的真实目标，两样都要留在计划里。
    #[test]
    fn a_resource_target_keeps_both_the_uri_and_the_real_path() {
        let uri = ResourceUri::parse("artifact://files/r/report.md").unwrap();
        let target = TargetRef::resource(
            uri.clone(),
            Some(PathBuf::from(
                "/home/u/.komo/sessions/s1/artifacts/r/report.md",
            )),
        );
        assert_eq!(target.uri(), Some(&uri));
        assert_eq!(
            target.path(),
            Some(Path::new("/home/u/.komo/sessions/s1/artifacts/r/report.md"))
        );
        assert_eq!(target.to_string(), "artifact://files/r/report.md");
    }

    /// 产物那条：落盘存的会话相对路径与模型看到的资源入口，是同一个映射。
    #[test]
    fn an_artifact_path_maps_to_its_resource_entry() {
        let uri =
            artifact_uri("artifacts/01a0c495-d37a-7036-83bc-cb9981ba308a/out/报告.md").unwrap();
        assert_eq!(
            uri.to_string(),
            "artifact://files/01a0c495-d37a-7036-83bc-cb9981ba308a/out/报告.md"
        );
        assert_eq!(
            uri.relative_path(),
            Some("01a0c495-d37a-7036-83bc-cb9981ba308a/out/报告.md")
        );
        assert_eq!(
            artifact_uri("artifacts/01a0c495-d37a-7036-83bc-cb9981ba308a/x.md"),
            Some(ResourceUri::ArtifactFile {
                path: "01a0c495-d37a-7036-83bc-cb9981ba308a/x.md".into()
            })
        );
        // 不是产物目录下的、或者想跳出去的，映射不出来。
        assert_eq!(
            artifact_uri("tool-output/run-1/call-7/attempt-1/stdout.txt"),
            None
        );
        assert_eq!(artifact_uri("artifacts/../state.db"), None);
        // 直接落在 `artifacts/` 下的文件也映射得出来——映射只管"这个路径是不是产物"，
        // "产物按 <run>/ 分目录"是生产者的约定（§4.7），不在这里硬编码。
        assert_eq!(
            artifact_uri("artifacts/run-1"),
            Some(ResourceUri::ArtifactFile {
                path: "run-1".into()
            })
        );
    }

    /// 工具输出的位置只有一处拼法：落盘与读回同源。
    #[test]
    fn the_output_file_path_is_derived_from_the_uri() {
        let run = RunId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308a");
        let call = ToolCallId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308b");
        let attempt = AttemptId::from_raw("01a0c495-d37a-7036-83bc-cb9981ba308c");
        let uri = ResourceUri::Output {
            run,
            call,
            attempt,
            file: OutputFile::Stderr,
        };
        assert_eq!(
            output_file_path(Path::new("/sessions/s1"), &uri),
            Some(PathBuf::from(format!(
                "/sessions/s1/tool-output/{}/{}/{}/stderr.txt",
                uri_run(&uri),
                uri_call(&uri),
                uri_attempt(&uri)
            )))
        );
    }

    fn uri_run(uri: &ResourceUri) -> String {
        let ResourceUri::Output { run, .. } = uri else {
            unreachable!()
        };
        run.to_string()
    }
    fn uri_call(uri: &ResourceUri) -> String {
        let ResourceUri::Output { call, .. } = uri else {
            unreachable!()
        };
        call.to_string()
    }
    fn uri_attempt(uri: &ResourceUri) -> String {
        let ResourceUri::Output { attempt, .. } = uri else {
            unreachable!()
        };
        attempt.to_string()
    }
}

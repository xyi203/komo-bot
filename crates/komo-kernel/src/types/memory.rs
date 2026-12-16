//! 记忆这一侧留在 kernel 的类型（`docs/lean.md` §5）：作用域、证据（目标用它记「用户原话」）、查询输出的宿主
//! 标记，以及老会话里 `memory.injected` 事件还带着的那几样（`RecallDiagnostics`、`ExternalText` …）——读老数据
//! 要用，所以留着。内置记忆本身（`MemoryItem` 与它的状态、种类、使用方式）已经下线。

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::ids::{EventId, MemoryId, RunId, Seq, SessionId};

/// 作用域，绑定当前操作者、稳定项目 ID 或实例 ID。工作路径相似**不**自动意味着同一
/// 项目（§9.2）。
///
/// 在 JSON 里是一个带 `kind` 的对象；在 **query string 里**是一行文本
/// （`personal` / `project:<id>` / `environment:<id>` / `agent:<id>`，见 [`Display`] 与 [`FromStr`]），
/// 因为 `?scope=` 装不下一个对象。两种写法必须能互相还原，所以它们有一个往返测试。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryScope {
    Personal,
    Project {
        project_id: String,
    },
    Environment {
        instance_id: String,
    },
    /// 某个 Agent 的私有记忆（`memory = "private"` 的 Profile 只读写这一格）。
    Agent {
        agent_id: String,
    },
}

impl fmt::Display for MemoryScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemoryScope::Personal => f.write_str("personal"),
            MemoryScope::Project { project_id } => write!(f, "project:{project_id}"),
            MemoryScope::Environment { instance_id } => write!(f, "environment:{instance_id}"),
            MemoryScope::Agent { agent_id } => write!(f, "agent:{agent_id}"),
        }
    }
}

/// 解析作用域文本失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("作用域要写成 personal / project:<id> / environment:<id> / agent:<id>，收到：{0}")]
pub struct MemoryScopeParseError(String);

impl FromStr for MemoryScope {
    type Err = MemoryScopeParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        let invalid = || MemoryScopeParseError(raw.to_string());
        match trimmed.split_once(':') {
            None if trimmed == "personal" => Ok(MemoryScope::Personal),
            None => Err(invalid()),
            Some((_, "")) => Err(invalid()),
            Some(("project", id)) => Ok(MemoryScope::Project {
                project_id: id.to_string(),
            }),
            Some(("environment", id)) => Ok(MemoryScope::Environment {
                instance_id: id.to_string(),
            }),
            Some(("agent", id)) => Ok(MemoryScope::Agent {
                agent_id: id.to_string(),
            }),
            Some(_) => Err(invalid()),
        }
    }
}

/// 这条内容是谁说的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    UserStatement,
    ToolObservation,
    ModelInference,
}

/// 证据引用：Session ID + event_id / seq 稳定定位原始消息或工具结果（§8.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceRef {
    /// 一条 JSONL 事件。
    Event {
        session: SessionId,
        event: EventId,
        seq: Seq,
    },
    /// 一条 Memos 记录（实例 + 记录 ID + 读到时的内容哈希）。
    Memos {
        instance: String,
        record_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_hash: Option<super::digest::ContentHash>,
    },
    /// Agent 在某个 Run 里写下的核对说明：事项按完成标准结案（`done --checked`）时，Run 里没有用户
    /// 原话就记这一句（`docs/goals.md` §4）。是 Agent 自己的核对，不是用户原话，也不指向一条事件。
    Check {
        session: SessionId,
        run: RunId,
        note: String,
    },
}

/// 一条证据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct Evidence {
    pub reference: EvidenceRef,
    pub provenance: Provenance,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub observed_at: Timestamp,
    /// 哪一次 Run 的处理提取出来的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_from_run: Option<RunId>,
}

/// 检索模式（§9.4）。默认 hybrid；keyword / vector 供明确选择与诊断。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    #[default]
    Hybrid,
    Keyword,
    Vector,
}

/// `komo memory recall` 在 Run 里输出的首行：retain 泵构建窗口时认这一行，把以它开头的工具结果挡在窗口外——
/// 查到的是已有记忆，不是新观察。认输出标记而不认命令行，命令可能经过管道、别名或脚本。CLI 与泵各在一端，
/// 只共享 kernel，所以串定义在这里。
pub const MEMORY_QUERY_MARKER: &str = "〔komo 记忆查询结果：已有记忆，不是新证据〕";

/// 召回的两条臂。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RecallArm {
    Keyword,
    Vector,
}

/// 一条留下的候选在两条臂里的原始分数（§9.4 相关度门槛）：关键词臂是归一化的 IDF 和，
/// 向量臂是余弦。不在某条臂的候选名单里就是 `None`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ArmScore {
    pub id: MemoryId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<f32>,
    /// 过了哪几道门槛；门槛不启用的臂不在其中。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<RecallArm>>"))]
    pub passed: Vec<RecallArm>,
}

/// 一段注入是怎么来的（附录 B.3.5 的"为什么选中"）。只记进 `memory.injected` 供事后
/// 排查，不参与"这一块与上一块是不是同一块"的判断。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecallDiagnostics {
    /// 这次召回用的模式；`None` = 没有跑检索（沿用锚，或检查点里带来的条目仍然有效）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RetrievalMode>,
    /// 向量臂没跑成，只有关键词臂（或整次召回失败）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub degraded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates_before_fusion: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates_after_fusion: Option<u32>,
    /// 筛完之后因 token 预算没放进注入段的条数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_by_budget: Option<u32>,
    /// 约定组因 `convention_tokens` 预算放不下、被截掉的条数（§9.4「约定不过门槛」）。截掉的
    /// 回到门槛那条路，过了门槛仍会渲染在约定组里。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conventions_over_budget: Option<u32>,
    /// 事项组因 `matter_tokens` 预算放不下、被截掉的条数（`docs/goals.md` §5）。截掉的不回落
    /// 到任何检索路。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // 线上与存盘的键不动：代码里叫 `items_over_budget`，序列化仍是 `matters_over_budget`。
    #[serde(rename = "matters_over_budget")]
    pub items_over_budget: Option<u32>,
    /// 留下的候选的两臂分数（§9.4）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arm_scores: Vec<ArmScore>,
    /// 被相关度门槛丢掉的条数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_by_threshold: Option<u32>,
    /// 这一块是沿用这一段之前钉下的那一块，没有重新召回。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reused_pin: bool,
    /// 外部提供方影子模式下它这一次召回了什么（`docs/memory.md` 附录 G）：只记录、不注入，事后按附录 D
    /// 的方法与注入的那一份比。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ShadowRecall>,
}

/// 影子召回的记录：外部提供方对同一句查询给了什么。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShadowRecall {
    /// 提供方名（`hindsight`）。
    pub provider: String,
    /// 按它自己的排序，至多 `top_k` 条。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hits: Vec<ShadowHit>,
    /// 没召回成（超时、连不上）的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

/// 影子召回的一条。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowHit {
    /// 提供方自己的 id。
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

/// Run 的记忆处理进度（`runs.memory_work`，§9.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryWork {
    Pending,
    Processing,
    Done,
    Error,
}

/// 这一轮注入了什么（`docs/agent.md` §13.2：渲染搬到 `komo-agent`，这个值类型留在 kernel）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Injection {
    /// 追加在系统提示后面的正文；`None` = 这一轮不注入。
    pub text: Option<String>,
    /// 注入了哪些条目的哪个版本——**审计证据**，resume 时重新核对（§9.7）。
    pub uses: Vec<super::turn::MemoryUse>,
    /// 事项组展示了哪些事项的哪一版（`docs/goals.md` §5）；与 `uses` 分开记。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    // 存盘的键不动：序列化仍是 `matter_uses`。
    #[serde(rename = "matter_uses")]
    pub item_uses: Vec<super::item::ItemUse>,
    /// 召回诊断。**不参与相等**：同一块沿用时它变（`reused_pin`），不该被当成换了一块。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<RecallDiagnostics>,
    /// `uses` 里外部提供方那几条注入时的正文（附录 G）。**不参与相等**：它与 `text` 同出一源。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<ExternalText>,
}

/// 外部提供方的一条注入时的正文（`docs/memory.md` 附录 G）。内置条目能在记忆库里按 id 查到正文，外部的不在库里，
/// 不在注入时记下来，界面上就只剩一个 id；提供方之后删了、改了，也仍显示当时注入的那句。只供展示，不参与核对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalText {
    pub memory: MemoryId,
    pub text: String,
}

impl PartialEq for Injection {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.uses == other.uses && self.item_uses == other.item_uses
    }
}

impl Eq for Injection {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_round_trips_through_its_query_string_spelling() {
        for scope in [
            MemoryScope::Personal,
            MemoryScope::Project {
                project_id: "komo".into(),
            },
            MemoryScope::Environment {
                instance_id: "nas".into(),
            },
            MemoryScope::Agent {
                agent_id: "helper".into(),
            },
        ] {
            let text = scope.to_string();
            assert_eq!(text.parse::<MemoryScope>().unwrap(), scope, "{text}");
        }
        assert_eq!(
            "  project:komo ".parse::<MemoryScope>().unwrap(),
            MemoryScope::Project {
                project_id: "komo".into()
            }
        );
        // 带冒号的 id 原样留着——项目 ID 是别人给的，不是这里的语法。
        assert_eq!(
            "project:a:b".parse::<MemoryScope>().unwrap(),
            MemoryScope::Project {
                project_id: "a:b".into()
            }
        );
        assert_eq!(
            "agent:helper".parse::<MemoryScope>().unwrap(),
            MemoryScope::Agent {
                agent_id: "helper".into()
            }
        );
        for bad in [
            "",
            "agent:",
            "agent",
            "personal:x",
            "project",
            "project:",
            "team:x",
            "PERSONAL",
        ] {
            assert!(bad.parse::<MemoryScope>().is_err(), "{bad}");
        }
    }
}

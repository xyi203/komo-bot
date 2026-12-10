//! 标识符：全部是 UUIDv7 的 newtype，serde 透明。
//!
//! kernel 不读时钟（§13.4），所以没有 `new()`——只有 `new_at(now)`，时间由调用方
//! 从 [`crate::traits::Clock`] 取。UUIDv7 的前 48 位就是这个时间戳，因此同一
//! Session 里生成的 ID 天然按时间有序，便于排查。

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::{NoContext, Uuid};

/// 解析标识符失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("不是合法的 UUID：{0}")]
pub struct IdParseError(String);

/// 由一个时刻生成 UUIDv7。
pub fn uuid_v7_at(now: Timestamp) -> Uuid {
    let unix = now.as_second();
    // 1970 之前的时刻在 v7 里没有表示；夹到 0 而不是 panic。
    let seconds = u64::try_from(unix).unwrap_or(0);
    let nanos = u32::try_from(now.subsec_nanosecond()).unwrap_or(0);
    Uuid::new_v7(uuid::Timestamp::from_unix(NoContext, seconds, nanos))
}

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
        #[serde(transparent)]
        $(#[$meta])*
        pub struct $name(String);

        impl $name {
            /// 由一个时刻生成一个新 ID。
            pub fn new_at(now: Timestamp) -> Self {
                Self(uuid_v7_at(now).to_string())
            }

            /// 由一个已有的 UUID 构造。
            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid.to_string())
            }

            /// 解析一个字符串，非 UUID 则报错。
            pub fn parse(raw: &str) -> Result<Self, IdParseError> {
                Uuid::parse_str(raw)
                    .map(Self::from_uuid)
                    .map_err(|_| IdParseError(raw.to_string()))
            }

            /// 不校验地包装一个字符串。只给测试替身与从数据库读回的行用。
            pub fn from_raw(raw: impl Into<String>) -> Self {
                Self(raw.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                Self::parse(raw)
            }
        }
    };
}

id_type!(
    /// 一段连续对话、工作目录与上下文的载体（§8.1）。
    SessionId
);
id_type!(
    /// 一次用户输入或一次触发引起的持久任务；重启前后保持同一 ID（§8.1）。
    RunId
);
id_type!(
    /// 一次有独立执行状态的逻辑调用。provider 的 call_id 另存（§8.1）。
    ToolCallId
);
id_type!(
    /// `ToolCall` 的一次实际执行尝试（`tool_attempts`）。
    AttemptId
);
id_type!(
    /// 一个定时任务定义（§10）。
    CronJobId
);
id_type!(
    /// 一条自动记忆（§9.2）；内容版本另见 `revision`。
    MemoryId
);
id_type!(
    /// 一个 Item（原目标与领域，`docs/goals.md` §3）；内容版本另见 `revision`。TS 名字保持 `MatterId`。
    #[cfg_attr(feature = "ts", ts(rename = "MatterId"))]
    ItemId
);
id_type!(
    /// 一次操作（计划的 `operation_id`，§7.2）。
    OperationId
);
id_type!(
    /// 一个执行者实例；领取代次绑定它（§8.7）。
    ExecutorId
);

/// 一条 Intervention 的 id（§7.5）。
///
/// **它不是一个新实体的主键**：清单是派生视图（`runs` 上的查询，§7.5 第 1 条），这个
/// id 就是"用哪个句柄去答复"——`verify` 与 `blocked` 都用 Run ID。它存在只是为了让 `runs.wait_ref` 有一个可查的值，而不是又造
/// 一张会与权威漂移的表。
///
/// 它不是 UUID，所以没有 `new_at`：值由已有的事实派生出来。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(transparent)]
pub struct InterventionId(String);

impl InterventionId {
    /// 不校验地包装。给"从数据库读回的行"与测试用。
    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// 一个 Run 上最多停着**一条**要人判断的 Intervention——执行器在第一条结果不明的
    /// 调用上就停下，不会带着两个悬空的调用等人。所以 Run ID 本身就是它的句柄。
    pub fn for_run(run: &RunId) -> Self {
        Self(run.as_str().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InterventionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for InterventionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for InterventionId {
    type Err = std::convert::Infallible;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Ok(Self::from_raw(raw))
    }
}

/// Session 内按追加顺序严格递增的事件序号（§8.3）。由 JSONL 写入器分配。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "number"))]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    pub const ZERO: Seq = Seq(0);

    pub fn next(self) -> Seq {
        Seq(self.0 + 1)
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 一次逻辑事件的 ID。重复提交同一 ID 必须幂等，内容不同则报错（§8.3）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(transparent)]
pub struct EventId(String);

impl EventId {
    pub fn new_at(now: Timestamp) -> Self {
        Self(uuid_v7_at(now).to_string())
    }

    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 幂等请求键（§8.5）：HTTP 调用方自带的键。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(type = "string"))]
#[serde(transparent)]
pub struct RequestKey(String);

impl RequestKey {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod props;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_generated_at_a_time_is_a_v7_uuid() {
        let id = SessionId::new_at("2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap());
        let parsed = Uuid::parse_str(id.as_str()).expect("是 UUID");
        assert_eq!(parsed.get_version_num(), 7);
    }

    #[test]
    fn ids_generated_later_sort_after_earlier_ones() {
        let early = RunId::new_at("2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap());
        let late = RunId::new_at("2026-09-15T09:00:00Z".parse::<jiff::Timestamp>().unwrap());
        assert!(early.as_str() < late.as_str());
    }

    #[test]
    fn id_serializes_as_a_bare_string() {
        let id = SessionId::from_raw("sess-1");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"sess-1\"");
        let back: SessionId = serde_json::from_str("\"sess-1\"").unwrap();
        assert_eq!(back, id);
    }

    #[test]
    fn parse_rejects_a_non_uuid() {
        assert!(SessionId::parse("not-a-uuid").is_err());
    }
}

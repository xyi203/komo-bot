//! /v1/interventions（§7.5）：需要介入的异常与答复的线上类型。
//!
//! 从 `http.rs` 按职责拆出，纯移动；类型仍经 `protocol::http::*` 重导出，路径不变。

use super::*;

/// 一条待处理的 Intervention。**清单是派生视图**：它是 `runs` 上的查询，没有自己的
/// 表——多一张表就多一处会与权威漂移的状态，而这次改造的全部理由
/// 就是不要那个（§8.9）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionSummary {
    /// 答复时用的句柄：`verify` / `blocked` 都是 Run ID。
    pub handle: String,
    pub kind: InterventionKind,
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 停在哪一次逻辑调用上（`verify` 一定有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<crate::types::ids::ToolCallId>,
    /// 一句话："哪里不清楚"。
    pub question: String,
    /// 这一条**此刻**允许答复什么。列表项自带答案菜单，界面不必自己推——推错一个
    /// 界面就会给出一个按下去没反应的答案（§11.3 的 TUI 菜单是同一条理由）。
    #[serde(default)]
    pub verdicts: Vec<InterventionVerdict>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    /// 一次调用的结果不明，等人核对（§8.6）。
    Verify,
    /// 前提没了：引用损坏、旧执行者未确认、会话不可服务（§8.9）。
    Blocked,
}

impl InterventionKind {
    /// 这一类能答什么，按固定顺序（界面直接照抄）。
    pub fn verdicts(self) -> Vec<InterventionVerdict> {
        match self {
            InterventionKind::Verify => vec![
                InterventionVerdict::Satisfied,
                InterventionVerdict::NotPerformed,
                InterventionVerdict::Abandon,
            ],
            InterventionKind::Blocked => {
                vec![InterventionVerdict::Resolve, InterventionVerdict::Abandon]
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InterventionKind::Verify => "verify",
            InterventionKind::Blocked => "blocked",
        }
    }
}

/// 一个结论。**没有"我确认副作用已发生"这一条**——操作者可能看错，而账本一旦这么记
/// 就再也纠不回来（§7.5）。`Satisfied` 说的是"核对之后目标已经是那个样子"，不是"我相信
/// 它跑过了"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InterventionVerdict {
    /// `verify`：核对后目标已满足——给那次调用补一条结果，原 Run 继续。
    Satisfied,
    /// `verify`：确定没执行——标记后重新入队，那次调用按原计划重放（§8.4）。
    NotPerformed,
    /// `blocked`：前提已处理，**重新观察并重新决策**（不强行放行）。
    Resolve,
    /// 两类共有：这条 Run 到此为止。
    Abandon,
}

impl InterventionVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            InterventionVerdict::Satisfied => "satisfied",
            InterventionVerdict::NotPerformed => "not_performed",
            InterventionVerdict::Resolve => "resolve",
            InterventionVerdict::Abandon => "abandon",
        }
    }

    /// CLI / 聊天的写法。也认几个手滑得不算离谱的拼法（`not-performed`、`notperformed`）。
    pub fn parse(raw: &str) -> Option<InterventionVerdict> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "satisfied" | "done" => Some(InterventionVerdict::Satisfied),
            "not_performed" | "not-performed" | "notperformed" => {
                Some(InterventionVerdict::NotPerformed)
            }
            "resolve" | "retry" => Some(InterventionVerdict::Resolve),
            "abandon" | "cancel" => Some(InterventionVerdict::Abandon),
            _ => None,
        }
    }

    /// 这个结论属于这一类吗（§7.5：结论按种类分派，不混用）。
    pub fn allowed_for(self, kind: InterventionKind) -> bool {
        kind.verdicts().contains(&self)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterventionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<InterventionKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InterventionListResponse {
    pub interventions: Vec<InterventionSummary>,
}

/// 单项详情。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InterventionDetail {
    Verify {
        summary: InterventionSummary,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_hash: Option<PlanHash>,
        reason: String,
    },
    Blocked {
        summary: InterventionSummary,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionAnswerRequest {
    pub verdict: InterventionVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<RequestKey>,
    /// 在 komo 起的 Run 里调用时 CLI 带上的身份（`KOMO_SESSION` / `KOMO_RUN`）。介入的答复只能由人给出
    /// （网页、终端），带着其中任何一个都被拒——与 `item answer` 一样（`docs/lean.md` §7.6），防误用，不是安全边界。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
}

/// 答复的结果。**已答复的返回原结论，不报错**（§11.3）——同一人连点两次，第二次得到
/// 的是"已经答过了"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct InterventionAnswerResponse {
    pub handle: String,
    pub kind: InterventionKind,
    pub verdict: InterventionVerdict,
    /// 这条 Run 现在的状态（`abandon` 之后是 `cancelled`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_state: Option<RunState>,
    /// 一句人话，回执直接用它。
    pub note: String,
    /// 这次请求没有改变任何东西，返回的是之前那个结论。
    #[serde(default)]
    pub already_answered: bool,
}

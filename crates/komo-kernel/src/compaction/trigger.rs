//! 压缩的触发（`docs/lean.md` §4.6）：只有两条。
//!
//! - **窗口保护**：上下文超过窗口的 [`DEFAULT_WINDOW_RATIO`]（hermes 的卫生线）就压——先衰减旧的大结果，
//!   不够再压成摘要；
//! - **超长**：provider 报上下文超长，强制压一次。
//!
//! 不再看缓存账：lean 下平时由模型自己管上下文（`tools.context`，§4.7），这里只兜底，所以也没有
//! "缓存已冷就改写""后台预备摘要""冷却期"这些旋钮。`CompactionDecision` 与 [`CompactionReason`]
//! 仍是 `komo.compaction` / `komo.decay` entry 与旧事件日志里记的那份线格式（旧 entry 里的经济账
//! 字段读得出来，新写的留空）。

use serde::{Deserialize, Serialize};

/// 窗口保护的默认比例。
pub const DEFAULT_WINDOW_RATIO: f64 = 0.85;

/// 上下文到这么多 token 就按"贴着窗口"处理：模型窗口乘 `ratio`，与 `max_context_tokens` 取先到的
/// 那个。不知道模型窗口时只按上限。
pub fn threshold(model_window: Option<u64>, max_context_tokens: u64, ratio: f64) -> u64 {
    model_window.map_or(max_context_tokens, |window| {
        ((window as f64 * ratio) as u64).min(max_context_tokens)
    })
}

/// 压或不压的理由。它会落进事件，所以是线格式；经济账那几种理由只在旧 entry 里还有。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionReason {
    /// 账算得过来（旧）。
    Economic,
    /// 贴着窗口，或 provider 报超长。
    WindowProtection,
    /// 提示缓存已经过期（旧）。
    CacheCold,
    /// 账算不过来（旧）。
    DeferredEconomic,
    /// 不是第一次：回本请求数乘上 margin 之后超过了剩余请求（旧）。
    DeferredSubsequentMargin,
    /// 不是第一次：连同前几次没还清的缓存债一起算，回本不了（旧）。
    DeferredCarriedDebt,
    /// 账算得过来，但上次压缩才过去没几次请求（旧）。
    DeferredPostCompactionCooldown,
    /// 估不出剩余请求（旧）。
    HorizonUnavailable,
    /// 不知道缓存写读价格比（旧）。
    CacheRatioUnavailable,
    /// 算得过来，但切不出可以收成摘要的那一段。
    NativeNotCompactable,
    /// 摘要不比原文短。
    NonPositiveSaving,
}

/// 往后还有几次请求的估计（旧经济账；只为读出旧 entry 里的决策而留）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestHorizon {
    pub completed_boundary_request_counts: Vec<u64>,
    pub requests_per_boundary_mean: f64,
    pub requests_per_boundary_lower_bound: f64,
    pub unbounded_expected_remaining_requests: u64,
    pub average_context_token_increment: Option<f64>,
    pub window_request_upper_bound: Option<u64>,
    pub expected_remaining_requests: u64,
}

/// 是什么触发了这次压缩（或衰减）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    WindowProtection,
    /// provider 已经以上下文超长拒了请求：不压这条 Run 就失败了。
    Overflow,
}

/// 一次决策。它会落进事件，事后能逐项核对；经济账那几格（`horizon`、回本请求数、缓存价格比……）
/// 新写的恒为空，字段留着是因为旧 entry 与旧二进制都按这个形状读。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionDecision {
    pub write_tokens: u64,
    pub archive_tokens: u64,
    pub memo_tokens: u64,
    /// 压缩之后（含摘要）上下文还剩多少。
    pub post_compaction_tokens: u64,
    pub context_tokens: u64,
    pub horizon: Option<RequestHorizon>,
    pub breakeven_requests: Option<f64>,
    pub combined_breakeven_requests: Option<f64>,
    pub effective_horizon_requests: Option<f64>,
    pub cache_write_read_ratio: Option<f64>,
    pub incremental_cache_cost_ratio: Option<f64>,
    pub prior_compaction_count: u64,
    pub requests_since_last_compaction: Option<u64>,
    pub carried_debt_tokens: f64,
    pub cache_debt_repayment_tokens: u64,
    pub compact: bool,
    pub reason: CompactionReason,
    /// provider 以上下文超长拒了请求，这次是强制压的（§6 溢出恢复）。`reason` 记成
    /// `window_protection`——加一个 reason 变体会让旧二进制解不出这条 `context.compacted`
    /// （已知 type 的 payload 解不出算损坏，不会落成 Unknown）；多一个字段旧二进制只是忽略。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_overflow: bool,
}

/// 一次压缩欠下的缓存债，和它之后每次请求还多少（旧经济账；lean 下欠债恒为 0）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CompactionDebt {
    pub debt_tokens: f64,
    pub repayment_tokens: u64,
}

impl CompactionDecision {
    /// 按触发条件与这次切点给出的数下结论：摘要比被收掉的那段小才压（否则 `non_positive_saving`）。
    pub fn new(
        trigger: Trigger,
        context_tokens: u64,
        archive_tokens: u64,
        memo_tokens: u64,
    ) -> Self {
        let compact = archive_tokens > memo_tokens;
        Self {
            write_tokens: context_tokens,
            archive_tokens,
            memo_tokens,
            post_compaction_tokens: context_tokens
                .saturating_sub(archive_tokens.saturating_sub(memo_tokens)),
            context_tokens,
            horizon: None,
            breakeven_requests: None,
            combined_breakeven_requests: None,
            effective_horizon_requests: None,
            cache_write_read_ratio: None,
            incremental_cache_cost_ratio: None,
            prior_compaction_count: 0,
            requests_since_last_compaction: None,
            carried_debt_tokens: 0.0,
            cache_debt_repayment_tokens: 0,
            compact,
            reason: if compact {
                CompactionReason::WindowProtection
            } else {
                CompactionReason::NonPositiveSaving
            },
            context_overflow: trigger == Trigger::Overflow,
        }
    }

    /// 照这个决策压了之后还掉多少：lean 下不记缓存债，只留"这次省了多少"。
    pub fn debt(&self) -> CompactionDebt {
        CompactionDebt {
            debt_tokens: 0.0,
            repayment_tokens: self.archive_tokens.saturating_sub(self.memo_tokens),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_threshold_is_the_smaller_of_the_window_share_and_the_cap() {
        assert_eq!(threshold(Some(200_000), 150_000, 0.85), 150_000);
        assert_eq!(threshold(Some(100_000), 150_000, 0.85), 85_000);
        assert_eq!(threshold(Some(1_000_000), 150_000, 0.85), 150_000);
        assert_eq!(
            threshold(None, 150_000, 0.85),
            150_000,
            "不知道窗口只按上限"
        );
        assert_eq!(threshold(None, u64::MAX, 0.85), u64::MAX);
    }

    #[test]
    fn a_summary_smaller_than_what_it_replaces_compacts_under_window_protection() {
        let decision = CompactionDecision::new(Trigger::WindowProtection, 10_000, 8_000, 500);
        assert!(decision.compact);
        assert_eq!(decision.reason, CompactionReason::WindowProtection);
        assert_eq!(decision.post_compaction_tokens, 2_500);
        assert!(!decision.context_overflow);
        assert_eq!(decision.debt().repayment_tokens, 7_500);
    }

    #[test]
    fn a_summary_not_smaller_than_the_archive_does_not_compact() {
        let decision = CompactionDecision::new(Trigger::WindowProtection, 10_000, 400, 500);
        assert!(!decision.compact);
        assert_eq!(decision.reason, CompactionReason::NonPositiveSaving);
    }

    #[test]
    fn an_overflow_is_marked_and_still_reported_as_window_protection() {
        let decision = CompactionDecision::new(Trigger::Overflow, 213_462, 190_000, 1_000);
        assert!(decision.compact && decision.context_overflow);
        assert_eq!(decision.reason, CompactionReason::WindowProtection);
        let json = serde_json::to_value(&decision).unwrap();
        assert_eq!(json["context_overflow"], true);
    }
}

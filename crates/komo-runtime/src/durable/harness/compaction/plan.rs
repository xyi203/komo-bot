//! 压不压、换不换（`docs/lean.md` §4.6）：窗口保护、空闲与超长。
//!
//! 窗口保护：估计的上下文到了阈值（模型窗口的 `window_ratio` 与 `max_context_tokens` 先到的那个）
//! 才判——先换短视图（衰减，比压缩便宜，不调模型）；没有可换的，或换完仍贴着窗口，就压成摘要。
//! 其余时候什么都不动：短任务从不改写前缀，缓存冷了、有了后台预备摘要这些都不再是理由。
//! 平时上下文由模型自己管（`tools.context`，§4.7），这里只兜底。
//!
//! 一切决定都是纯函数：输入是已提交的 entry、推导出的上下文和钩子给的设置，输出是一个
//! [`Plan`]。生成任务的 `prepare` 调它，溢出恢复调 [`plan_overflow`]。

use komo_kernel::compaction::{CompactionDecision, OnlineState, Trigger};
use komo_kernel::durable::compaction::{
    Cut, DecayCandidate, decay_candidates, estimate_messages_tokens, select_cut,
};
use komo_kernel::durable::{ContextView, EntryRecord, Message};
use komo_kernel::projection::DecayPolicy;

use super::setup::{CompactionSettings, CompactionSetup};

/// 一次 `prepare` 的结论。
#[derive(Debug, Clone)]
pub enum Plan {
    /// 不是时候：没贴着窗口；刚压过 / 刚被拒过 / 压不动。
    Nothing,
    /// 把这批有资格的结果换成短视图（一条只带 `edits` 的 write entry）。
    Decay {
        candidates: Vec<DecayCandidate>,
        decision: CompactionDecision,
    },
    /// 贴着窗口：阻塞压缩，生成等它。
    Compact { decision: CompactionDecision },
}

pub struct PlanInput<'a> {
    pub entries: &'a [EntryRecord],
    pub view: &'a ContextView,
    /// 这次 `prepare` 计划写的 system 消息：请求会带上它们，估价也要算。
    pub planned: &'a [Message],
    pub online: &'a OnlineState,
    pub setup: &'a CompactionSetup,
    /// 这一轮的模型：窗口从它来。
    pub model: &'a komo_kernel::types::model::ModelConfig,
    /// 工具结果的衰减策略（`ToolEnv.projection.decay`）；`None` = 不衰减。
    pub decay: Option<DecayPolicy>,
}

/// 估出来的与上一次请求实报的取大（SoL-Pi 同口径）：估计对中日韩文字偏低，实报又不含上一次
/// 回复之后新加的东西。
fn context_tokens(input: &PlanInput<'_>) -> u64 {
    let estimated =
        estimate_messages_tokens(&input.view.messages) + estimate_messages_tokens(input.planned);
    estimated.max(input.online.last_context_tokens.unwrap_or(0))
}

/// 这一刻压不压 / 换不换。
pub fn plan(input: PlanInput<'_>) -> Plan {
    let threshold = input.setup.settings.threshold(input.model);
    plan_at(input, threshold)
}

pub(super) fn plan_at(input: PlanInput<'_>, threshold: u64) -> Plan {
    let tokens = context_tokens(&input);
    if tokens < threshold {
        return Plan::Nothing;
    }
    // 两次改写之间至少要有一次真正的请求：刚压过 / 刚换过就再来一次，只会白白重写缓存。
    if input.online.requests_since_last_compaction() == Some(0) {
        return Plan::Nothing;
    }
    let candidates = input
        .decay
        .as_ref()
        .map(|policy| decay_candidates(input.entries, input.view, policy))
        .unwrap_or_default();
    if candidates.is_empty() {
        return compact_under_pressure(&input, tokens, threshold).unwrap_or(Plan::Nothing);
    }
    let saving: u64 = candidates
        .iter()
        .map(|candidate| {
            candidate
                .full_tokens
                .saturating_sub(komo_kernel::compaction::estimate_tokens(&candidate.decayed))
        })
        .sum();
    // 换完仍贴着窗口：下一次请求又会触发，每次只省一点却整段重写前缀。
    // 能压就直接压（摘要把这些结果一起收掉）；压不了才退回衰减。
    if tokens.saturating_sub(saving) >= threshold
        && let Some(compact) = compact_under_pressure(&input, tokens, threshold)
    {
        return compact;
    }
    Plan::Decay {
        decision: CompactionDecision::new(Trigger::WindowProtection, tokens, saving, 0),
        candidates,
    }
}

/// 贴着窗口时的阻塞压缩；压缩关着、刚被拒、切不出来，或压完还贴着窗口（一轮一次摘要，什么
/// 都换不回来）就是 `None`。
fn compact_under_pressure(input: &PlanInput<'_>, tokens: u64, threshold: u64) -> Option<Plan> {
    let settings = &input.setup.settings;
    if !input.setup.enabled || input.online.compaction_refused {
        return None;
    }
    let cut = select_cut(input.view, settings.keep_recent_tokens)?;
    let decision = CompactionDecision::new(
        Trigger::WindowProtection,
        tokens,
        cut.archive_tokens,
        settings.memo_tokens,
    );
    if !decision.compact || decision.post_compaction_tokens >= threshold {
        return None;
    }
    Some(Plan::Compact { decision })
}

/// provider 已经以上下文超长拒了请求：不看 `enabled`（不压这条 run 就失败了），也不判贴不贴窗口
/// （字节 / 4 的估计可能比 provider 的分词低）——按 `keep_recent_tokens` 切，强制压一次。
///
/// 不压（`None`）的情形都让 run 照原样失败：上次压成摘要之后一次成功的请求都还没有（刚压过
/// 还是超长，再压只会转圈）；切不出可收的一段（比如只剩最后一轮）；摘要不比那一段小。
pub fn plan_overflow(
    view: &ContextView,
    online: &OnlineState,
    settings: &CompactionSettings,
) -> Option<(CompactionDecision, Cut)> {
    if online.requests_since_last_summary() == Some(0) {
        return None;
    }
    let tokens =
        estimate_messages_tokens(&view.messages).max(online.last_context_tokens.unwrap_or(0));
    let cut = select_cut(view, settings.keep_recent_tokens)?;
    let decision = CompactionDecision::new(
        Trigger::Overflow,
        tokens,
        cut.archive_tokens,
        settings.memo_tokens,
    );
    decision.compact.then_some((decision, cut))
}

#[cfg(test)]
mod tests {
    use komo_kernel::durable::{ContentBlock, ConversationId, EntryId, StopReason, derive_context};
    use komo_kernel::types::model::ModelConfig;
    use serde_json::json;

    use super::*;

    const CONV: ConversationId = ConversationId::new(1);

    /// 窗口 1000、比例 1.0：阈值 1000。
    fn settings() -> CompactionSettings {
        CompactionSettings {
            keep_recent_tokens: 1,
            memo_tokens: 50,
            max_context_tokens: 10_000_000,
            window_ratio: 1.0,
        }
    }

    fn setup(enabled: bool) -> CompactionSetup {
        CompactionSetup {
            enabled,
            settings: settings(),
            model: model(1000),
            fallback: None,
            prompt: Default::default(),
            retry: Default::default(),
            cache_key: None,
        }
    }

    fn model(window: u64) -> ModelConfig {
        ModelConfig {
            provider: "responses".into(),
            base_url: "http://localhost".into(),
            model: "m".into(),
            api_key_env: "KEY".into(),
            auth: None,
            effort: None,
            efforts: None,
            timeout_secs: 5,
            context_window: Some(window),
            price: None,
        }
    }

    fn entry(n: u64, kind: &str, message: Message) -> EntryRecord {
        EntryRecord::new(EntryId::new(n), CONV, kind).with_model(vec![message])
    }

    /// 用户 · 调用 c1 · 结果 c1（`bytes` 字节，带 decayed）· 调用 c2 · 结果 c2 · 回答。
    fn history(bytes: usize) -> Vec<EntryRecord> {
        let call = |id: &str| {
            Message::assistant(
                vec![ContentBlock::tool_call(id, "read", json!({}))],
                StopReason::ToolUse,
                1,
            )
        };
        let result = |n: u64, id: &str| {
            entry(
                n,
                "komo.tool-result",
                Message::tool_result(id, "read", "x".repeat(bytes), 1),
            )
            .with_data(json!({ "decayed": "short" }))
        };
        vec![
            entry(1, "komo.user", Message::user("go", 1)),
            entry(2, "komo.assistant", call("c1")),
            result(3, "c1"),
            entry(4, "komo.assistant", call("c2")),
            result(5, "c2"),
            entry(
                6,
                "komo.assistant",
                Message::assistant(vec![ContentBlock::text("ok")], StopReason::Stop, 1),
            ),
        ]
    }

    const POLICY: DecayPolicy = DecayPolicy {
        threshold_bytes: 100,
        full_sends: 1,
        head_bytes: 10,
        tail_bytes: 10,
    };

    fn run(
        entries: &[EntryRecord],
        online: &OnlineState,
        setup: &CompactionSetup,
        decay: Option<DecayPolicy>,
    ) -> Plan {
        let view = derive_context(entries, None);
        let model = setup.model.clone();
        plan(PlanInput {
            entries,
            view: &view,
            planned: &[],
            online,
            setup,
            model: &model,
            decay,
        })
    }

    fn no_decay(setup: &CompactionSetup, entries: &[EntryRecord], online: &OnlineState) -> Plan {
        run(entries, online, setup, None)
    }

    #[test]
    fn nothing_happens_below_the_threshold_even_when_results_could_decay() {
        let entries = history(400);
        let online = OnlineState::default();
        assert!(matches!(
            run(&entries, &online, &setup(true), Some(POLICY)),
            Plan::Nothing
        ));
    }

    #[test]
    fn the_threshold_is_the_window_ratio_of_the_model_window_capped_by_the_max() {
        let settings = CompactionSettings {
            window_ratio: 0.85,
            max_context_tokens: 150_000,
            ..settings()
        };
        assert_eq!(settings.threshold(&model(100_000)), 85_000);
        assert_eq!(settings.threshold(&model(1_000_000)), 150_000);
    }

    #[test]
    fn a_decay_that_leaves_the_window_pressed_compacts_instead() {
        // 两条结果换完只省两三百 token，前面那条长输入还压着窗口。
        let mut entries = vec![entry(0, "komo.user", Message::user("y".repeat(4000), 1))];
        entries.extend(history(400));
        let online = OnlineState::default();
        let decay = |enabled| run(&entries, &online, &setup(enabled), Some(POLICY));
        assert!(
            matches!(decay(true), Plan::Compact { .. }),
            "{:?}",
            decay(true)
        );
        // 压缩关着：衰减是唯一能减的，照旧换。
        assert!(matches!(decay(false), Plan::Decay { .. }));
    }

    #[test]
    fn pressure_prefers_decay_over_compaction_and_compaction_needs_enabled() {
        let entries = history(2000);
        let online = OnlineState::default();
        let plan = run(&entries, &online, &setup(true), Some(POLICY));
        let Plan::Decay {
            candidates,
            decision,
        } = plan
        else {
            panic!("decay expected, got {plan:?}");
        };
        assert_eq!(candidates.len(), 2, "both results were sent at least once");
        assert_eq!(
            decision.reason,
            komo_kernel::compaction::CompactionReason::WindowProtection
        );
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Compact { .. }
        ));
        assert!(matches!(
            no_decay(&setup(false), &entries, &online),
            Plan::Nothing
        ));
    }

    #[test]
    fn a_rewrite_right_after_a_rewrite_waits_for_a_real_request() {
        let entries = history(2000);
        let mut online = OnlineState::default();
        online.record_compaction(Default::default());
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Nothing
        ));
        online.record_provider_request(Some(10));
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Compact { .. }
        ));
    }

    #[test]
    fn a_refused_summary_is_not_asked_for_again_under_window_pressure() {
        let entries = history(2000);
        let mut online = OnlineState::default();
        online.record_skipped(true);
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Nothing
        ));
        online.record_tool_work();
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Compact { .. }
        ));
    }

    /// 阻塞阈值 1000：压完还剩的比阈值多就是白压，先不压。
    #[test]
    fn compaction_that_would_still_leave_the_context_over_the_threshold_is_not_started() {
        let mut entries = history(2000);
        // 切点之后留下一条巨大的输入：压掉前面也降不到阈值以下。
        entries.push(entry(7, "komo.user", Message::user("y".repeat(8000), 1)));
        let online = OnlineState::default();
        assert!(matches!(
            no_decay(&setup(true), &entries, &online),
            Plan::Nothing
        ));
    }

    #[test]
    fn overflow_recovery_is_forced_once_per_summary_and_needs_something_to_cut() {
        let entries = history(2000);
        let view = derive_context(&entries, None);
        let settings = settings();
        let online = OnlineState::default();
        let (decision, cut) = plan_overflow(&view, &online, &settings).expect("forced");
        assert!(decision.compact && decision.context_overflow);
        assert_eq!(cut.first_kept, EntryId::new(6));
        // 刚压成摘要、之后一次成功的请求都还没有：再压只会转圈。
        let mut after_summary = OnlineState::default();
        after_summary.record_compaction(Default::default());
        assert!(plan_overflow(&view, &after_summary, &settings).is_none());
        after_summary.record_provider_request(Some(1));
        assert!(plan_overflow(&view, &after_summary, &settings).is_some());
        // 一条输入：没有可收的。
        let lone = derive_context(&entries[..1], None);
        assert!(plan_overflow(&lone, &online, &settings).is_none());
    }
}

//! 压缩钩子（`AgentHooks::compaction`）：`[compaction]` 的旋钮、摘要提示、摘要用的模型。
//!
//! - 开关与阈值每次读**当前**快照（热重载）：窗口保护的比例与上限、切点保留的近期轮次、摘要的尺寸。
//! - 摘要提示用 komo-agent 的 [`SUMMARY_INSTRUCTIONS`]（旧在线压缩的同一份），摘要后面接
//!   [`SUMMARY_FOOTER`]（原文去哪找回），短于 [`SUMMARY_MIN_CHARS`] 的摘要当退化回复再要。
//! - 摘要用这一轮的模型（同旧实现：压缩请求与它压的那条会话同一个模型与缓存键）。

use crate::agent::context::compaction::{SUMMARY_FOOTER, SUMMARY_INSTRUCTIONS, SUMMARY_MIN_CHARS};
use komo_kernel::protocol::config::{CompactionConfig, ConfigSnapshot};
use komo_runtime::durable::harness::{CompactionSettings, CompactionSetup, SummaryPrompt};

use crate::chat::agent_env::Resolved;
use crate::chat::agent_env::windows::WindowCache;

/// 跟在 `<conversation>…</conversation>` 后面的指令（系统提示是 [`SUMMARY_INSTRUCTIONS`]）。
const SUMMARY_REQUEST: &str = "上面是要压缩的工作记录，按系统提示的要求写摘要。只输出摘要正文。";

/// 外部 agent 驱动的对话不自动压缩：上下文是它自己的，这里的记录不发给任何模型。用户手动压缩时用主模型写摘要。
pub(super) fn build(
    windows: &WindowCache,
    config: &ConfigSnapshot,
    resolved: &Resolved,
    model: komo_kernel::types::model::ModelConfig,
    fallback: Option<String>,
) -> CompactionSetup {
    let (mut enabled, settings) = settings_for(&config.compaction, resolved.is_task());
    let mut model = model;
    if model.driver().is_some() {
        enabled = false;
        model = config.model.clone();
        model.context_window = windows.effective(&model);
    }
    CompactionSetup {
        enabled,
        settings,
        model,
        fallback,
        prompt: SummaryPrompt {
            system: SUMMARY_INSTRUCTIONS.to_owned(),
            instructions: SUMMARY_REQUEST.to_owned(),
            footer: Some(SUMMARY_FOOTER.to_owned()),
            min_chars: SUMMARY_MIN_CHARS,
        },
        retry: resolved.budget.retry,
        cache_key: Some(resolved.cache_key.clone()),
    }
}

/// worker（任务会话）有自己���上下文预算（`worker_max_context_tokens`）：阈值取与主会话的小者，
/// 而且不看 `enabled`——预算是强制的。预算写 0 时 worker 跟主会话一样。
fn settings_for(compaction: &CompactionConfig, worker: bool) -> (bool, CompactionSettings) {
    let mut settings = CompactionSettings::from(compaction);
    let budget = compaction.worker_max_context_tokens;
    if !worker || budget == 0 {
        return (compaction.enabled, settings);
    }
    settings.max_context_tokens = settings.max_context_tokens.min(budget);
    (true, settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_compacts_at_its_own_budget_even_with_compaction_off() {
        let compaction = CompactionConfig {
            enabled: false,
            max_context_tokens: 600_000,
            worker_max_context_tokens: 150_000,
            ..CompactionConfig::default()
        };
        let (enabled, settings) = settings_for(&compaction, true);
        assert!(enabled);
        assert_eq!(settings.max_context_tokens, 150_000);

        let (enabled, settings) = settings_for(&compaction, false);
        assert!(!enabled, "主会话照 [compaction] enabled");
        assert_eq!(settings.max_context_tokens, 600_000);
    }

    #[test]
    fn a_worker_budget_never_raises_the_main_threshold_and_zero_turns_it_off() {
        let lower_main = CompactionConfig {
            enabled: true,
            max_context_tokens: 100_000,
            worker_max_context_tokens: 150_000,
            ..CompactionConfig::default()
        };
        assert_eq!(
            settings_for(&lower_main, true).1.max_context_tokens,
            100_000
        );

        let off = CompactionConfig {
            enabled: false,
            worker_max_context_tokens: 0,
            ..CompactionConfig::default()
        };
        assert!(!settings_for(&off, true).0);
    }
}

//! 额度用完（`docs/komo_bot.md` §8.5）：429 带着很长的 `Retry-After`（套餐的用量窗口到几小时后才
//! 重置）不是"再试几次就好"，按次数退避等于白白失败。这里把它单独分出来：不吃重试次数，一直挂到
//! 额度恢复。
//!
//! 等的时候每 [`PROBE_MS`] 仍发一次请求，不是一觉睡到重置时刻：用户中途换了模型、加了账号、提前
//! 重置了用量，下一次探测就接着跑（重试回到 `prepare`，模型每次重新解析）。

use komo_kernel::durable::ConversationId;
use komo_kernel::durable::legacy_events::MAIN_REPLY_ENTRY;
use komo_kernel::types::turn::LlmError;
use serde_json::json;

use crate::durable::error::DurableError;
use crate::durable::tx::{EntryDraft, Tx};

/// `Retry-After` 超过这么久就算额度用完；等额度时也每隔这么久探一次。不超过的照常按次数退避。
pub(super) const PROBE_MS: u64 = 600_000;

/// 从第一次撞上算起最多等这么久。周额度这类要等好几天的直接失败：几天后突然接着跑，
/// 当时的上下文多半已经过时。
pub(super) const MAX_WAIT_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Quota {
    /// 不是额度用完：照常按次数退避。
    No,
    Wait {
        /// 这次等待从什么时候开始（跨探测不变）。
        since: i64,
        /// 服务端说的恢复时刻。
        resumes_at: i64,
        /// 下一次探测的时刻。
        until: i64,
    },
    /// 恢复时刻超出 [`MAX_WAIT_MS`]。
    TooLong { resumes_at: i64 },
}

/// `since` = 已经在等额度时，那次等待的起点。
pub(super) fn classify(error: &LlmError, now: i64, since: Option<i64>) -> Quota {
    let Some(after) = komo_llm::retry_after_ms(error).filter(|after| *after > PROBE_MS) else {
        return Quota::No;
    };
    let since = since.unwrap_or(now);
    let resumes_at = now.saturating_add(i64::try_from(after).unwrap_or(i64::MAX));
    if resumes_at.saturating_sub(since) > MAX_WAIT_MS {
        return Quota::TooLong { resumes_at };
    }
    Quota::Wait {
        since,
        resumes_at,
        until: now + PROBE_MS as i64,
    }
}

/// 给人看的恢复时刻：带时区偏移，Gateway 跑在别的时区也不会看错。
pub(super) fn clock_text(at: i64) -> String {
    jiff::Timestamp::from_millisecond(at).map_or_else(
        |_| "很久以后".to_owned(),
        |at| {
            at.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%m-%d %H:%M（UTC%:z）")
                .to_string()
        },
    )
}

/// 在对话里说一句在等额度。没有 `model`：只给人看，不进模型上下文。
pub(super) async fn announce(
    tx: &mut Tx,
    conversation: ConversationId,
    now: i64,
    resumes_at: i64,
) -> Result<(), DurableError> {
    let text = format!(
        "模型额度用完了，预计 {}恢复。这一轮先挂着，恢复后自动接着跑；期间每 {} 分钟试一次，换模型也会在下次试的时候生效。不想等就停止这一轮。",
        clock_text(resumes_at),
        PROBE_MS / 60_000,
    );
    tx.append_entry(
        conversation,
        EntryDraft::new(MAIN_REPLY_ENTRY).with_data(json!({
            "text": text,
            "at": now,
            "source": "quota",
            "resumesAt": resumes_at,
        })),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 3_600_000;

    fn throttled(retry_after_ms: Option<u64>) -> LlmError {
        LlmError::Throttled {
            message: "usage limit reached".into(),
            retry_after_ms,
        }
    }

    #[test]
    fn only_a_long_retry_after_counts_as_quota() {
        assert_eq!(classify(&throttled(None), 0, None), Quota::No);
        assert_eq!(classify(&throttled(Some(PROBE_MS)), 0, None), Quota::No);
        let server = LlmError::Rejected {
            status: 503,
            message: "busy".into(),
        };
        assert_eq!(classify(&server, 0, Some(0)), Quota::No);
        assert_eq!(
            classify(&throttled(Some(3 * HOUR)), 1_000, None),
            Quota::Wait {
                since: 1_000,
                resumes_at: 1_000 + 3 * HOUR as i64,
                until: 1_000 + PROBE_MS as i64,
            }
        );
    }

    #[test]
    fn the_whole_wait_is_bounded_from_its_start() {
        assert!(matches!(
            classify(&throttled(Some(25 * HOUR)), 0, None),
            Quota::TooLong { .. }
        ));
        let now = 20 * HOUR as i64;
        assert!(matches!(
            classify(&throttled(Some(5 * HOUR)), now, None),
            Quota::Wait { .. }
        ));
        assert!(
            matches!(
                classify(&throttled(Some(5 * HOUR)), now, Some(0)),
                Quota::TooLong { .. }
            ),
            "a reset that keeps moving does not extend the wait"
        );
        assert!(matches!(
            classify(&throttled(Some(u64::MAX)), now, None),
            Quota::TooLong { .. }
        ));
    }
}

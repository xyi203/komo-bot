//! 主动看看的预检与降频（`docs/redesign-product.md` §2 第 4 点、§7）：先跑一段**不调模型**的检查，
//! 自上次真跑以来事项、worker、定时、git 都没变就不起轮次；连续 [`QUIET_STREAK`] 次真跑都没提出建议，
//! 降成每天最多一次，并在主对话里说一句。提出过建议就恢复。
//!
//! 状态在 bot 目录的 `memory/.look-around.json`（同 Tidy-up 的 `.tidy-up.json`），不改 bot.toml——
//! 降频是运行时的刹车，不是改用户的配置。

use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;
use komo_kernel::durable::records::SessionKind;
use komo_kernel::types::digest::ContentHash;
use serde::{Deserialize, Serialize};

use super::durable::chats::say::{Say, SaySource};
use super::state::GatewayState;

/// 连续这么多次真跑都没有产出就降频。
pub const QUIET_STREAK: u32 = 10;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PrecheckState {
    /// 上次真跑时的指纹。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fingerprint: Option<String>,
    /// 上次真跑的时刻（毫秒）。
    #[serde(default)]
    last_run_ms: i64,
    /// 上次真跑的结果还没算进 `quiet_runs`（下一次预检时看它之后有没有新建议）。
    #[serde(default)]
    pending: bool,
    /// 连续没有产出的真跑次数。
    #[serde(default)]
    quiet_runs: u32,
    /// 已经降成每天最多一次。
    #[serde(default)]
    throttled: bool,
}

fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("memory").join(".look-around.json")
}

fn load_state(dir: &Path) -> PrecheckState {
    std::fs::read_to_string(state_path(dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, state: &PrecheckState) {
    let text = serde_json::to_string_pretty(state).expect("PrecheckState 可序列化");
    if let Err(error) = crate::bot_files::atomic_write(&state_path(dir), &text) {
        tracing::warn!(%error, "主动看看的预检状态没写下来");
    }
}

/// 这一槽要不要跑：`Some(原因)` = 不跑（调度器记成 skipped 并留痕）。
pub async fn precheck(state: &GatewayState, agent: &str, now: Timestamp) -> Option<String> {
    let dir = state.bot_files(agent).dir().to_path_buf();
    let mut st = load_state(&dir);
    let snapshot = state.snapshot();
    let zone = super::owner_time::owner_zone(&snapshot);
    let today = now.to_zoned_datetime(zone.clone()).date();

    // 上一次真跑有没有产出：之后有没有新建议。
    if st.pending {
        let since = Timestamp::from_millisecond(st.last_run_ms).unwrap_or(Timestamp::UNIX_EPOCH);
        let produced = state
            .suggestions
            .list(Some(agent), true)
            .await
            .unwrap_or_default()
            .iter()
            .any(|item| item.created_at >= since);
        st.pending = false;
        if produced {
            st.quiet_runs = 0;
            st.throttled = false;
        } else {
            st.quiet_runs = st.quiet_runs.saturating_add(1);
            if st.quiet_runs >= QUIET_STREAK && !st.throttled {
                st.throttled = true;
                announce_throttle(state, agent, st.quiet_runs).await;
            }
        }
    }

    let fingerprint = fingerprint(state, agent, today).await;
    let decision = if st.fingerprint.as_deref() == Some(fingerprint.as_str()) {
        Some("自上次以来事项、worker、定时与 git 都没有变化".to_owned())
    } else if st.throttled
        && st.last_run_ms > 0
        && Timestamp::from_millisecond(st.last_run_ms)
            .map(|at| at.to_zoned_datetime(zone).date() == today)
            .unwrap_or(false)
    {
        Some(format!(
            "连续 {} 次没有产出，已降为每天最多一次，今天已经看过",
            st.quiet_runs
        ))
    } else {
        st.fingerprint = Some(fingerprint);
        st.last_run_ms = now.as_millisecond();
        st.pending = true;
        None
    };
    save_state(&dir, &st);
    decision
}

/// 在这个 bot 的主对话里说一句降频了（同一天同一个 bot 只说一次）。
async fn announce_throttle(state: &GatewayState, agent: &str, runs: u32) {
    let Ok(core) = state.core() else { return };
    let Ok((record, _)) = core.main_session(agent).await else {
        return;
    };
    let say = Say {
        text: format!(
            "主动看看连续 {runs} 次都没有找到要提醒你的事，我先把它降到每天最多一次；有了新建议会自动恢复。"
        ),
        model_note: None,
        source: SaySource::Cron,
        key: format!(
            "look-around-throttle:{agent}:{}",
            state.clock.now().as_millisecond()
        ),
        data: serde_json::json!({ "lookAround": true, "throttled": true }),
    };
    if let Err(error) = core.say_in(&record.id, say).await {
        tracing::warn!(%error, agent, "主动看看降频的那句话没投出去");
    }
}

/// 不调模型的指纹：事项、这个 bot 的 worker、用户建的定时、工作目录的 git 状态，再加上用户时区的
/// 日期（闲置事项靠时间流逝才算出来，同一天没变化才跳过）。
async fn fingerprint(state: &GatewayState, agent: &str, today: jiff::civil::Date) -> String {
    let mut parts: Vec<String> = vec![format!("date:{today}")];

    if let Ok(items) = state.items.list(None, false).await {
        parts.push(format!(
            "items:{}",
            serde_json::to_string(&items).unwrap_or_default()
        ));
    }

    if let Ok(core) = state.core()
        && let Ok(sessions) = core.list_sessions(false).await
    {
        let mut workers: Vec<String> = sessions
            .iter()
            .filter(|record| record.kind == SessionKind::Task)
            .filter(|record| record.agent.as_deref().is_none_or(|owner| owner == agent))
            .map(|record| {
                format!(
                    "{}@{}:{:?}",
                    record.id, record.last_message_at, record.lifecycle
                )
            })
            .collect();
        workers.sort();
        parts.push(format!("workers:{}", workers.join(",")));
    }

    if let Ok(jobs) = state.cron.list().await {
        let mut rows: Vec<String> = jobs
            .iter()
            .filter(|job| !super::look_around::is_builtin_job(job.id.as_str()))
            .map(|job| {
                format!(
                    "{}:{}:{:?}:{:?}",
                    job.id, job.version, job.status, job.last_error
                )
            })
            .collect();
        rows.sort();
        parts.push(format!("cron:{}", rows.join(",")));
    }

    let workspace = state
        .snapshot()
        .agent
        .get(agent)
        .and_then(|profile| profile.workspace.clone());
    if let Some(dir) = workspace {
        parts.push(format!("git:{}", git_state(&dir).await));
    }

    ContentHash::of_str(&parts.join("\n")).to_string()
}

/// `HEAD` 与 `status --porcelain`；不是仓库或 git 跑不起来就是空串。
async fn git_state(dir: &Path) -> String {
    let run = |args: &'static [&'static str]| {
        let dir = dir.to_path_buf();
        async move {
            let child = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .kill_on_drop(true)
                .output();
            match tokio::time::timeout(Duration::from_secs(5), child).await {
                Ok(Ok(output)) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).into_owned()
                }
                _ => String::new(),
            }
        }
    };
    let head = run(&["rev-parse", "HEAD"]).await;
    let status = run(&["status", "--porcelain"]).await;
    format!("{head}{status}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::{DEFAULT_BOT_ID, TestGateway};

    /// 什么都没变：第一次真跑，第二次跳过并说出理由。
    #[tokio::test]
    async fn nothing_new_since_the_last_run_skips_the_slot() {
        let gateway = TestGateway::start().await;
        let state = gateway.state();
        let now = state.clock.now();
        assert_eq!(precheck(state, DEFAULT_BOT_ID, now).await, None);
        let second = precheck(state, DEFAULT_BOT_ID, now).await;
        assert!(
            second.as_deref().unwrap_or("").contains("没有变化"),
            "{second:?}"
        );
    }

    /// 第 10 次真跑之后仍没有建议：降成每天最多一次，同一天再来就跳过；状态记下了降频。
    #[tokio::test]
    async fn ten_quiet_runs_throttle_to_once_a_day() {
        let gateway = TestGateway::start().await;
        let state = gateway.state();
        let now = state.clock.now();
        let dir = state.bot_files(DEFAULT_BOT_ID).dir().to_path_buf();
        save_state(
            &dir,
            &PrecheckState {
                fingerprint: Some("上一次".into()),
                last_run_ms: now.as_millisecond(),
                pending: true,
                quiet_runs: QUIET_STREAK - 1,
                throttled: false,
            },
        );
        let skipped = precheck(state, DEFAULT_BOT_ID, now).await;
        assert!(
            skipped.as_deref().unwrap_or("").contains("每天最多一次"),
            "{skipped:?}"
        );
        let st = load_state(&dir);
        assert!(st.throttled);
        assert_eq!(st.quiet_runs, QUIET_STREAK);
        assert!(!st.pending);
    }
}

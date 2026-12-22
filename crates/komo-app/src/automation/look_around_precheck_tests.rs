use crate::automation::look_around_precheck::*;
use crate::test_support::harness::{DEFAULT_BOT_ID, TestGateway};

/// 什么都没变：第一次真跑，第二次跳过并说出理由。
#[tokio::test]
async fn nothing_new_since_the_last_run_skips_the_slot() {
    let gateway = TestGateway::start().await;
    let state = gateway.state();
    let now = state.clock.now();
    assert_eq!(
        precheck(state.automations(), DEFAULT_BOT_ID, now).await,
        None
    );
    let second = precheck(state.automations(), DEFAULT_BOT_ID, now).await;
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
    let skipped = precheck(state.automations(), DEFAULT_BOT_ID, now).await;
    assert!(
        skipped.as_deref().unwrap_or("").contains("每天最多一次"),
        "{skipped:?}"
    );
    let st = load_state(&dir);
    assert!(st.throttled);
    assert_eq!(st.quiet_runs, QUIET_STREAK);
    assert!(!st.pending);
}

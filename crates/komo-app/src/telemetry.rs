//! 主链路的指标（`docs/observability.md` §3.2）：从已提交的批次里读，不在执行引擎里埋点。
//!
//! 任务与输入的记录自带起止时刻，订阅 `Line` 的提交就够算耗时，也天然满足"提交之后才发"。模型请求的
//! 指标在 [`komo_llm::telemetry::Measured`]，提交线自己的在 `komo-runtime` 的 `line.rs`。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::records::{InputState, SubmissionKind, TaskOutcome, TaskState};
use komo_kernel::durable::{Message, StorageWrite, TaskRecord};
use komo_kernel::traits::Clock;
use komo_kernel::types::refs::ToolResultStatus;
use komo_runtime::durable::Publication;
use komo_runtime::durable::harness::TOOL_KIND;
use komo_runtime::durable::harness::nested::NestedDoc;

use crate::durable::DurableCore;

/// 启动的一段花了多久。用 gauge：每次上报都带着最近一次启动的值，也当作"komo 还在"的心跳。
pub fn startup(stage: &'static str, took: Duration) {
    tracing::event!(
        target: "komo::metrics",
        tracing::Level::DEBUG,
        {
        gauge.komo.startup.duration = took.as_secs_f64(),
        komo.startup.stage = stage,
        }
    );
}

/// 订阅提交，给结束的任务与输入记指标。在 `core.resume()` 之前调，恢复里结算的才不会漏。
pub(crate) fn watch(core: &DurableCore) {
    let clock = Arc::clone(&core.clock);
    let _ = core
        .engine
        .line()
        .subscribe_commits(move |publication| record(publication, &*clock));
}

fn record(publication: &Publication, clock: &dyn Clock) {
    for write in &publication.writes {
        match write {
            StorageWrite::Task(task) => record_task(task, &publication.writes),
            StorageWrite::Submission(submission) => {
                let SubmissionKind::Input { state } = &submission.kind else {
                    continue;
                };
                let outcome = match state {
                    InputState::Done { .. } => "done",
                    InputState::Unanswered { reason, .. } => unanswered(reason),
                    InputState::Queued | InputState::Placed { .. } => continue,
                };
                let Some(created) = submission.created_at else {
                    continue;
                };
                let now = (clock.now().as_nanosecond() / 1_000_000) as i64;
                tracing::event!(
                    target: "komo::metrics",
                    tracing::Level::DEBUG,
                    {
                    histogram.komo.run.duration = seconds(created, now),
                    komo.run.outcome = outcome,
                    }
                );
            }
            _ => {}
        }
    }
}

fn record_task(task: &TaskRecord, writes: &[StorageWrite]) {
    let TaskState::Terminal { outcome } = &task.state else {
        return;
    };
    let (Some(started), Some(ended)) = (task.started_at, task.ended_at) else {
        return;
    };
    let took = seconds(started, ended);
    let outcome = match outcome {
        TaskOutcome::Completed { .. } => "completed",
        TaskOutcome::Failed { .. } => "failed",
        TaskOutcome::Aborted { .. } => "aborted",
        TaskOutcome::Orphaned { .. } => "orphaned",
        TaskOutcome::Faulted { .. } => "faulted",
    };
    tracing::event!(
        target: "komo::metrics",
        tracing::Level::DEBUG,
        {
        histogram.komo.task.duration = took,
        komo.task.name = task.kind.as_str(),
        komo.task.outcome = outcome,
        }
    );
    if task.kind != TOOL_KIND {
        return;
    }
    let Some((tool, status)) = tool_result(task, writes) else {
        return;
    };
    tracing::event!(
        target: "komo::metrics",
        tracing::Level::DEBUG,
        {
        histogram.komo.tool.duration = took,
        gen_ai.tool.name = tool.as_str(),
        komo.tool.status = if outcome == "completed" { status } else { outcome },
        }
    );
}

/// 工具报错时任务照样 `completed`，成败要看同一次提交里的结果：模型发起的在结果 entry 里，
/// 脚本里的嵌套调用在 `komo.nested` document 里。没有结果的（被放弃的孤儿任务）是 `None`。
fn tool_result(task: &TaskRecord, writes: &[StorageWrite]) -> Option<(String, &'static str)> {
    writes.iter().find_map(|write| match write {
        StorageWrite::Entry(entry) if entry.by_task == Some(task.id) => {
            entry.model.iter().flatten().find_map(|message| {
                let Message::ToolResult(result) = message else {
                    return None;
                };
                let status = if result.is_error {
                    "failed"
                } else {
                    "completed"
                };
                Some((result.tool_name.clone(), status))
            })
        }
        StorageWrite::DocumentChange { value, .. } => {
            if value.get("taskId")?.as_u64() != Some(task.id.get()) {
                return None;
            }
            let doc: NestedDoc = serde_json::from_value(value.clone()).ok()?;
            let result = doc.result?;
            let status = if result.uncertain || result.status() == Some(ToolResultStatus::Uncertain)
            {
                "uncertain"
            } else if result.error.is_some() || result.status() == Some(ToolResultStatus::Failed) {
                "failed"
            } else {
                "completed"
            };
            Some((doc.name, status))
        }
        _ => None,
    })
}

/// 没答上的原因。孤儿任务的原因是一句话，收成 `other`，维度才不会越长越多。
fn unanswered(reason: &str) -> &'static str {
    const KNOWN: [&str; 8] = [
        "no_model",
        "model_error",
        "aborted",
        "faulted",
        "reset",
        "budget",
        "stale",
        "stopped",
    ];
    KNOWN
        .into_iter()
        .find(|known| *known == reason)
        .unwrap_or("other")
}

fn seconds(from: i64, to: i64) -> f64 {
    (to - from).max(0) as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use komo_llm::telemetry::capture::{Capture, EventRec};
    use serde_json::json;

    use crate::chat::sessions::NewSession;
    use crate::chat::submit::InputRequest;
    use crate::test_support::harness::{
        FakeLlm, TestGateway, bare_config_toml, call_round, text_round,
    };

    fn field(events: &[EventRec], key: &str) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| event.fields.get(key).cloned())
            .collect()
    }

    /// 一次带工具的运行：每次模型请求、每个工具、整次运行各记一笔；命令退出非 0 记成失败
    /// （任务本身是 `completed`），脚本里的嵌套调用按它自己的名字记。维度里没有 id。
    #[tokio::test]
    async fn a_run_reports_its_model_calls_tools_and_outcome_once() {
        let capture = Capture::default();
        let _guard = capture.install();
        let llm = FakeLlm::new(vec![vec![
            call_round(1, "c1", "bash", json!({"command": "echo hi"})),
            call_round(2, "c2", "bash", json!({"command": "exit 3"})),
            call_round(
                3,
                "c3",
                "codemode",
                json!({"description": "测试", "code": "try { await tools.bash({command: 'exit 4'}) } catch (e) {}"}),
            ),
            text_round(4, "好了"),
        ]]);
        let gateway = TestGateway::with(&bare_config_toml(""), llm).await;
        let core = gateway.state().core().unwrap();
        let session = core
            .create_session(NewSession::new("assistant"))
            .await
            .unwrap()
            .id;
        let accepted = core
            .submit_input(&session, InputRequest::new("跑几个命令").request_id("k"))
            .await
            .unwrap();
        gateway.wait_run(&accepted.run).await;

        let runs = capture.metrics("histogram.komo.run.duration");
        assert_eq!(field(&runs, "komo.run.outcome"), ["done"]);

        let tools = capture.metrics("histogram.komo.tool.duration");
        assert_eq!(
            field(&tools, "gen_ai.tool.name"),
            ["bash", "bash", "bash", "codemode"]
        );
        assert_eq!(
            field(&tools, "komo.tool.status"),
            ["completed", "failed", "failed", "completed"]
        );

        let calls = capture.metrics("histogram.gen_ai.client.operation.duration");
        assert_eq!(
            field(&calls, "komo.llm.role")
                .iter()
                .filter(|role| *role == "main")
                .count(),
            4
        );
        assert!(
            !capture
                .metrics("histogram.komo.durable.commit.duration")
                .is_empty()
        );
        let stages = capture.metrics("gauge.komo.startup.duration");
        assert!(field(&stages, "komo.startup.stage").contains(&"recover.reconcile".to_owned()));

        for event in capture.all_metrics() {
            for (key, value) in &event.fields {
                assert!(
                    *value != session && !key.ends_with(".id"),
                    "指标里不该有 id：{key}={value}"
                );
            }
        }
    }

    #[test]
    fn an_unknown_reason_does_not_become_a_new_label() {
        assert_eq!(super::unanswered("model_error"), "model_error");
        assert_eq!(super::unanswered("任务 42 的所有者没了"), "other");
    }
}

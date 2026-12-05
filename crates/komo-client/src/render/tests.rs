//! 渲染函数的快照测试：协议类型 → 字符串，全是纯函数。

use super::*;
use komo_kernel::cron::{CronJob, TimeZone, Trigger};
use komo_kernel::protocol::PROTOCOL_VERSION;
use komo_kernel::protocol::config::{KeyPath, SourceFile};
use komo_kernel::protocol::http::{InterventionKind, RunSummary, SessionSummary, ToolCallSummary};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{CronJobId, MemoryId, RunId, Seq, SessionId};
use komo_kernel::types::memory::{Evidence, EvidenceRef, ExtractionMetadata, MemoryUsage};
use komo_kernel::types::model::Effort;
use komo_kernel::types::refs::{ContentRef, OutputRef};
use komo_kernel::types::status::{RetryCause, WaitReason};
use komo_kernel::types::turn::MemoryUse;
use std::path::PathBuf;

const NOW: Timestamp = jiff::Timestamp::constant(1789545600, 0) /* 2026-09-16T08:00:00Z */;

/// 测试用的固定样本。
mod fixture {
    use jiff::Timestamp;
    use komo_kernel::protocol::http::{InterventionKind, InterventionSummary};
    use komo_kernel::types::digest::ContentHash;
    use komo_kernel::types::ids::{OperationId, RunId, SessionId, ToolCallId};
    use komo_kernel::types::plan::{
        ExecutionPlan, Operation, PlanSource, PlanTarget, PlanVersions, RecoveryMode, TargetAccess,
    };

    pub const T0: Timestamp = jiff::Timestamp::constant(1789545600, 0) /* 2026-09-16T08:00:00Z */;

    pub fn session() -> SessionId {
        SessionId::from_raw("sess-1")
    }

    pub fn run() -> RunId {
        RunId::from_raw("run-1")
    }

    pub fn call() -> ToolCallId {
        ToolCallId::from_raw("call-7")
    }

    pub fn plan() -> ExecutionPlan {
        ExecutionPlan {
            operation_id: OperationId::from_raw("op-1"),
            source: PlanSource::Interactive { session: session() },
            tool: "bash".into(),
            operation: Operation::ShellCommand {
                command: "rm -rf build".into(),
            },
            run: Some(run()),
            tool_call: Some(call()),
            args: serde_json::json!({ "command": "rm -rf build" }),
            cwd: Some("/home/u/project".into()),
            targets: vec![PlanTarget::local(
                "/home/u/project/build",
                TargetAccess::Write,
            )],
            versions: PlanVersions {
                code: Some(ContentHash::of_str("rm -rf build")),
                env: None,
            },
            recovery: RecoveryMode::NoSafeRecovery,
            then_run: None,
        }
    }

    /// 一条待处理 Intervention 的摘要（`GET /v1/interventions` 的一项，§7.5）。
    ///
    /// `verdicts` 用 kernel 给这一类定的那几档：清单里"此刻能答什么"就是它，界面不该自己推。
    pub fn intervention_summary(
        handle: &str,
        kind: InterventionKind,
        question: &str,
    ) -> InterventionSummary {
        InterventionSummary {
            handle: handle.to_string(),
            kind,
            session: session(),
            run: Some(run()),
            call: Some(call()),
            question: question.to_string(),
            verdicts: kind.verdicts(),
            created_at: T0,
        }
    }
}

// ---- session list ----

/// 监听清单：跑着的写已跑与距截止，结束的写原因、不写截止；脚本在下一行。
#[test]
fn a_monitor_list_shows_age_deadline_title_and_session() {
    use komo_kernel::protocol::http::{MonitorListResponse, MonitorSummary};
    assert_eq!(
        monitor_list(&MonitorListResponse::default(), NOW),
        "没有监听"
    );
    let running = MonitorSummary {
        handle: "7".into(),
        title: "CI".into(),
        session: Some(SessionId::from_raw("sess-1")),
        state: "running".into(),
        reason: None,
        started_at: NOW - jiff::SignedDuration::from_mins(90),
        deadline: NOW + jiff::SignedDuration::from_mins(30),
        command: "gh run watch 1".into(),
        detached: false,
    };
    let ended = MonitorSummary {
        handle: "8".into(),
        state: "ended".into(),
        reason: Some("timeout".into()),
        session: None,
        ..running.clone()
    };
    let text = monitor_list(
        &MonitorListResponse {
            monitors: vec![running, ended],
        },
        NOW,
    );
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "#7 运行中 · 已跑 1 时 30 分 · 距截止 30 分 0 秒 · 「CI」 · 会话 sess-1"
    );
    assert_eq!(lines[1], "  gh run watch 1");
    assert_eq!(lines[2], "#8 已结束（timeout） · 已跑 1 时 30 分 · 「CI」");
}

/// 会话搜索：一个命中一段，会话 ID 在前；任务短号、派它的会话、监听写在第二行；片段逐条列出。
#[test]
fn a_session_search_names_the_session_the_ids_to_follow_and_the_snippets() {
    use komo_kernel::protocol::http::{SessionSearchHit, SessionSearchResponse};
    assert_eq!(
        session_search(&SessionSearchResponse::default()),
        "没有匹配的会话"
    );
    let response = SessionSearchResponse {
        hits: vec![SessionSearchHit {
            session: SessionId::from_raw("sess-9"),
            title: "盯 CI".into(),
            kind: "task".into(),
            matched_at: NOW,
            task: Some("#12".into()),
            parent_session: Some(SessionId::from_raw("sess-1")),
            monitors: vec!["#7「CI」".into()],
            matches: 2,
            snippets: vec!["助手：CI 挂了".into()],
        }],
    };
    let text = session_search(&response);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "sess-9 · task · 盯 CI");
    assert!(
        lines[1].contains("2 处") && lines[1].contains("任务 #12"),
        "{text}"
    );
    assert!(lines[1].contains("派它的会话 sess-1") && lines[1].contains("监听 #7「CI」"));
    assert_eq!(lines[2], "  - 助手：CI 挂了");
}

#[test]
fn a_session_list_shows_status_and_title() {
    let response = SessionListResponse {
        sessions: vec![
            SessionSummary {
                session: SessionId::from_raw("sess-1"),
                title: "清理构建目录".into(),
                state: SessionState::Active,
                workdir: Some("/home/u/project".into()),
                current_run: Some(RunId::from_raw("run-1")),
                current_state: Some(RunState::Waiting),
                // 「为什么它不动」那一格：`session list` 就靠它答（§8.4）。
                current_wait: Some(WaitReason::Retry {
                    attempts: 2,
                    not_before: NOW + jiff::SignedDuration::from_secs(30),
                    cause: RetryCause::RateLimited,
                }),
                applied_seq: Seq(9),
                created_at: NOW,
                updated_at: NOW,
                kind: "normal".into(),
                home: None,
                task: None,
                cost: None,
            },
            SessionSummary {
                session: SessionId::from_raw("sess-2"),
                title: String::new(),
                state: SessionState::Active,
                workdir: None,
                current_run: None,
                current_state: None,
                current_wait: None,
                applied_seq: Seq(0),
                created_at: NOW,
                updated_at: NOW,
                kind: "normal".into(),
                home: None,
                task: None,
                cost: None,
            },
        ],
        next_cursor: None,
    };
    let printed = session_list(&response, NOW);
    insta_like(
        &printed,
        &[
            "SESSION",
            "sess-1",
            "等待中",
            // §8.4：状态只说"能不能跑"，这一列还要答"为什么它不动"。
            "等待中 · 30s 后重试（限流，第 2 次）",
            "清理构建目录 · /home/u/project",
            "sess-2",
            "空闲",
            "（无标题）",
        ],
    );
}

/// `komo session list`（`docs/background-tasks.md`）：任务会话在标题前带一个
/// `任务·#短号` 标注，短号与回执 / `follow` 同一个口径；主 / 普通会话的输出一个字不变
/// （不改变既有用户可见文本）。
#[test]
fn a_task_session_is_marked_with_its_short_id() {
    let printed = session_list(
        &SessionListResponse {
            sessions: vec![
                SessionSummary {
                    session: SessionId::from_raw("0190f000-aaaa-7000-8000-0000003f2a9c"),
                    title: "查空调状态".into(),
                    state: SessionState::Active,
                    workdir: None,
                    current_run: None,
                    current_state: None,
                    current_wait: None,
                    applied_seq: Seq(0),
                    created_at: NOW,
                    updated_at: NOW,
                    kind: "task".into(),
                    home: Some(SessionId::from_raw("sess-home")),
                    task: None,
                    cost: None,
                },
                SessionSummary {
                    session: SessionId::from_raw("sess-main"),
                    title: "闲聊".into(),
                    state: SessionState::Active,
                    workdir: None,
                    current_run: None,
                    current_state: None,
                    current_wait: None,
                    applied_seq: Seq(0),
                    created_at: NOW,
                    updated_at: NOW,
                    kind: "main".into(),
                    home: None,
                    task: None,
                    cost: None,
                },
            ],
            next_cursor: None,
        },
        NOW,
    );
    assert!(printed.contains("任务·#2a9c 查空调状态"), "{printed}");
    // 主会话那一行不带任何标注——既有输出一个字不变。
    let main_line = printed
        .lines()
        .find(|line| line.contains("sess-main"))
        .expect("主会话那一行");
    assert!(main_line.contains("闲聊"), "{main_line}");
    assert!(!main_line.contains("任务·#"), "{main_line}");
}

/// §7.5：`Dependency` **不进**干预清单（等前一条 Run 不是"等人"），所以清单外的这一列
/// 是它唯一说得清的地方——"排队二十分钟"里有一半是它。
#[test]
fn a_session_list_says_when_a_run_is_waiting_on_an_earlier_one() {
    let printed = session_list(
        &SessionListResponse {
            sessions: vec![SessionSummary {
                session: SessionId::from_raw("sess-3"),
                title: "后面的那条".into(),
                state: SessionState::Active,
                workdir: None,
                current_run: Some(RunId::from_raw("run-3")),
                current_state: Some(RunState::Waiting),
                current_wait: Some(WaitReason::Dependency {
                    run: RunId::from_raw("run-2"),
                }),
                applied_seq: Seq(0),
                created_at: NOW,
                updated_at: NOW,
                kind: "normal".into(),
                home: None,
                task: None,
                cost: None,
            }],
            next_cursor: None,
        },
        NOW,
    );
    assert!(printed.contains("等待中 · 在等 Run run-2"), "{printed}");
}

/// §8.10：逻辑删除过的会话与活会话在这一列唯一的区别就是那个标注——`active` 留空，
/// 另外三个各印各的词。
#[test]
fn a_session_list_marks_every_state_that_is_not_active() {
    let session = |state| SessionSummary {
        session: SessionId::from_raw("sess-1"),
        title: "清理".into(),
        state,
        workdir: None,
        current_run: None,
        current_state: None,
        current_wait: None,
        applied_seq: Seq(0),
        created_at: NOW,
        updated_at: NOW,
        kind: "normal".into(),
        home: None,
        task: None,
        cost: None,
    };
    let printed = session_list(
        &SessionListResponse {
            sessions: vec![
                session(SessionState::Active),
                session(SessionState::Closing),
                session(SessionState::Deleted),
                session(SessionState::Purged),
            ],
            next_cursor: None,
        },
        NOW,
    );
    assert!(printed.contains("正在关闭"), "{printed}");
    assert!(printed.contains("已删除"), "{printed}");
    assert!(printed.contains("已回收"), "{printed}");
    // `active` 是常态，不占一列噪音。
    assert!(!printed.contains("使用中"), "{printed}");
}

#[test]
fn an_empty_session_list_says_so() {
    assert_eq!(
        session_list(&SessionListResponse::default(), NOW),
        "没有会话"
    );
}

// ---- run inspect ----

fn run_detail(state: ToolCallState) -> RunDetail {
    RunDetail {
        summary: RunSummary {
            run: RunId::from_raw("run-1"),
            session: SessionId::from_raw("sess-1"),
            state: RunState::Completed,
            wait: None,
            source: komo_kernel::types::plan::PlanSource::Interactive {
                session: SessionId::from_raw("sess-1"),
            },
            rounds: 2,
            created_at: NOW,
            ended_at: Some(NOW + jiff::SignedDuration::from_secs(9)),
        },
        calls: vec![ToolCallSummary {
            call: fixture::call(),
            tool: "bash".into(),
            state,
            attempts: 2,
            plan_hash: Some(fixture::plan().plan_hash()),
            output: Some(OutputRef(ContentRef {
                path: "tool-output/run-1/call-7/attempt-2/output.json".into(),
                size: 12,
                hash: ContentHash::of_str("x"),
                pointer: None,
            })),
            preview: Some("removed 12 files".into()),
        }],
        final_message: Some("清完了。".into()),
        memories: vec![MemoryUse {
            memory: MemoryId::from_raw("mem-1"),
            revision: 3,
        }],
        recall: None,
        model: None,
        duration_ms: None,
        failure: None,
        tokens: None,
        cost_usd: None,
        compactions: Vec::new(),
    }
}

#[test]
fn run_inspect_prints_two_question_marks_for_an_uncertain_call() {
    let printed = run_inspect(&run_detail(ToolCallState::Uncertain), NOW);
    assert!(printed.contains("?? bash"), "{printed}");
    // §8.6：不能装成失败，也不能用重试成功盖掉。
    assert!(printed.contains("结果不明"), "{printed}");
    assert!(printed.contains("尝试 2 次"), "{printed}");
    assert!(printed.contains("mem-1@3"), "§9.7 的审计证据：{printed}");
}

fn inspected_detail() -> RunDetail {
    use komo_kernel::protocol::http::{CompactionSummary, TokenTotals};
    use komo_kernel::types::memory::{RecallDiagnostics, RetrievalMode};

    let mut detail = run_detail(ToolCallState::Completed);
    detail.model = Some("gpt-5".into());
    detail.duration_ms = Some(9_000);
    detail.failure = Some("额度用完了".into());
    detail.tokens = Some(TokenTotals {
        input: Some(1200),
        output: Some(80),
        cache_read: Some(900),
        cache_write: None,
    });
    detail.cost_usd = Some(0.129);
    detail.compactions = vec![
        CompactionSummary {
            outcome: "compacted".into(),
            archive_tokens: Some(40_000),
            post_compaction_tokens: Some(6_000),
            decayed_calls: None,
            reason: Some("cache_cold".into()),
        },
        CompactionSummary {
            outcome: "decayed".into(),
            decayed_calls: Some(4),
            ..CompactionSummary::default()
        },
    ];
    detail.recall = Some(RecallDiagnostics {
        mode: Some(RetrievalMode::Hybrid),
        degraded: true,
        degraded_reason: Some("向量端点不通".into()),
        candidates_before_fusion: Some(12),
        candidates_after_fusion: Some(8),
        dropped_by_budget: Some(2),
        conventions_over_budget: None,
        matters_over_budget: None,
        arm_scores: vec![],
        dropped_by_threshold: None,
        reused_pin: false,
        shadow: None,
    });
    detail
}

#[test]
fn run_inspect_prints_model_duration_failure_usage_compaction_and_recall() {
    let printed = run_inspect(&inspected_detail(), NOW);
    for expected in [
        "模型   gpt-5",
        "耗时 9s",
        "失败   额度用完了",
        "用量   输入 1200 · 输出 80 · 缓存读 900",
        "成本   $0.13",
        "压缩   摘要 · 原 40000 tok · 压后上下文 6000 tok · cache_cold",
        "压缩   衰减 4 个结果",
        "召回   hybrid · 降级（向量端点不通） · 候选 12→8 · 预算挤掉 2",
    ] {
        assert!(printed.contains(expected), "缺 {expected:?}：\n{printed}");
    }
    assert!(!printed.contains("缓存写"), "没人报的项不印：{printed}");
}

#[test]
fn run_inspect_stays_quiet_when_the_server_gives_none_of_the_new_facts() {
    let printed = run_inspect(&run_detail(ToolCallState::Completed), NOW);
    for absent in ["模型 ", "失败 ", "用量 ", "压缩 ", "召回 ", "耗时"] {
        assert!(
            !printed.contains(absent),
            "{absent:?} 不该出现：\n{printed}"
        );
    }

    let mut detail = run_detail(ToolCallState::Completed);
    detail.recall = Some(komo_kernel::types::memory::RecallDiagnostics {
        reused_pin: true,
        ..Default::default()
    });
    assert!(run_inspect(&detail, NOW).contains("召回   沿用这一段钉下的那块"));
}

#[test]
fn an_old_server_body_without_the_new_fields_still_decodes() {
    let body = r#"{"run":"run-1","session":"sess-1","state":"completed","source":{"kind":"interactive","session":"sess-1"},"rounds":1,"created_at":"2026-09-15T08:00:00Z"}"#;
    let detail: RunDetail = serde_json::from_str(body).expect("老响应照常解码");
    assert!(detail.tokens.is_none() && detail.recall.is_none() && detail.compactions.is_empty());
}

#[test]
fn run_inspect_marks_each_call_state_differently() {
    let markers: Vec<&str> = [
        ToolCallState::Planned,
        ToolCallState::Started,
        ToolCallState::Completed,
        ToolCallState::Failed,
        ToolCallState::Uncertain,
    ]
    .into_iter()
    .map(call_marker)
    .collect();
    assert_eq!(markers, vec!["··", "▶ ", "ok", "!!", "??"]);
}

/// §8.4：`waiting` 一个词说不出"在等什么"——摘要里那一格（`wait`）现在有了，就要印出来。
#[test]
fn run_inspect_says_what_a_waiting_run_is_waiting_for() {
    // 等一条**依赖**：它不进干预清单（§7.5——等前一条 Run 不是等人），所以这里是它唯一
    // 说得清的地方。
    let mut detail = run_detail(ToolCallState::Started);
    detail.summary.state = RunState::Waiting;
    detail.summary.wait = Some(WaitReason::Dependency {
        run: RunId::from_raw("run-9"),
    });
    let printed = run_inspect(&detail, NOW);
    assert!(printed.contains("等待中 · 在等 Run run-9"), "{printed}");

    // 退了休的 `Interrupted` 不再是状态，而"上一次执行没收尾"仍然说得出来。
    let mut detail = run_detail(ToolCallState::Started);
    detail.summary.state = RunState::Abandoned;
    let printed = run_inspect(&detail, NOW);
    assert!(printed.contains("不等于用户取消"), "{printed}");

    // 理由缺了（老数据）也不许编一个：只说"停着，不是结束"。
    let mut detail = run_detail(ToolCallState::Started);
    detail.summary.state = RunState::Waiting;
    let printed = run_inspect(&detail, NOW);
    assert!(printed.contains("停着，不是结束"), "{printed}");
    assert!(!printed.contains("在等 Run"), "{printed}");
}

// ---- intervention ----

/// §7.5：一张表列出两类，每一条都带句柄、种类、问题与**它此刻能答什么**。
#[test]
fn an_intervention_list_names_both_kinds_and_what_they_take() {
    let printed = interventions(&InterventionListResponse {
        interventions: vec![
            fixture::intervention_summary(
                "run-1",
                InterventionKind::Verify,
                "上次那个调用发生了没有",
            ),
            fixture::intervention_summary(
                "run-2",
                InterventionKind::Blocked,
                "会话已删除，内容读不出来",
            ),
        ],
    });
    insta_like(
        &printed,
        &[
            "句柄",
            "种类",
            "会话",
            "问题",
            "可答结论",
            "run-1",
            "结果不明",
            "satisfied / not_performed / abandon",
            "run-2",
            "阻塞",
            "resolve / abandon",
            "komo intervention answer",
            "一次答一条",
        ],
    );
    assert!(!printed.contains("approve"), "{printed}");
}

/// 没有待处理时也要说清楚"没有"——空清单是 `/pending` 唯一的回答。
#[test]
fn an_empty_intervention_list_says_so() {
    assert_eq!(
        interventions(&InterventionListResponse::default()),
        "没有待处理的事项"
    );
}

/// `verify` / `blocked` 的详情要说得出路：它是什么、要核对什么、能答什么。
#[test]
fn an_intervention_detail_says_what_to_check_and_what_it_takes() {
    let summary =
        fixture::intervention_summary("run-1", InterventionKind::Verify, "上次那个调用发生了没有");
    let printed = intervention_detail(&InterventionDetail::Verify {
        summary,
        tool: "memos.write".into(),
        plan_hash: Some(fixture::plan().plan_hash()),
        reason: "副作用可能已经发生，完整输出没落盘".into(),
    });
    insta_like(
        &printed,
        &[
            "句柄   run-1（结果不明）",
            "会话",
            "memos.write",
            "副作用可能已经发生",
            "satisfied / not_performed / abandon",
        ],
    );

    let summary = fixture::intervention_summary("run-2", InterventionKind::Blocked, "会话已删除");
    let printed = intervention_detail(&InterventionDetail::Blocked {
        summary,
        reason: "会话已删除：内容读不出来，不许领这条 Run".into(),
    });
    insta_like(
        &printed,
        &[
            "句柄   run-2（阻塞）",
            "不许领这条 Run",
            "resolve / abandon",
        ],
    );
}

// ---- 定时（目标上的定时，原独立的 cron 清单）----

/// 这几条测试只关心「一个定时怎么渲染」；按 Job 摆样本比按 `MatterSchedule` 摆省事，这里转一道。
#[allow(dead_code)]
struct CronJobStatus {
    job: CronJobId,
    next_run_at: Option<Timestamp>,
    last: Option<komo_kernel::cron::CronFiring>,
}

struct CronListResponse {
    jobs: Vec<CronJob>,
    status: Vec<CronJobStatus>,
}

fn cron_list(response: &CronListResponse, now: Timestamp) -> String {
    let schedules: Vec<MatterSchedule> = response
        .jobs
        .iter()
        .map(|job| MatterSchedule {
            job: job.clone(),
            last: response
                .status
                .iter()
                .find(|status| status.job == job.id)
                .and_then(|status| status.last.clone()),
        })
        .collect();
    schedule_list(&schedules, now)
}

#[test]
fn a_cron_list_shows_the_next_slot_and_how_far_off_it_is() {
    let jobs = vec![
        CronJob {
            id: CronJobId::from_raw("job-1"),
            name: "早报".into(),
            version: 3,
            trigger: Trigger::Cron {
                expr: "0 9 * * *".into(),
                tz: TimeZone::new("Asia/Shanghai"),
            },
            prompt: "把昨天的事说一遍".into(),
            command: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: Some(NOW + jiff::SignedDuration::from_hours(2)),
            last_error: None,
        },
        CronJob {
            id: CronJobId::from_raw("job-2"),
            name: "坏掉的".into(),
            version: 1,
            trigger: Trigger::At { at: NOW },
            prompt: "x".into(),
            command: None,
            workdir: None,
            status: JobStatus::Paused,
            overlap: OverlapPolicy::Allow,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: None,
            last_error: Some("时区 Mars/Olympus 解析不了".into()),
        },
    ];
    let response = CronListResponse {
        status: vec![
            // 上一次跑成了，会话号在这一行上——「Cron 的结果去原 Session 查看」（§10）。
            CronJobStatus {
                job: CronJobId::from_raw("job-1"),
                next_run_at: jobs[0].next_run_at,
                last: Some(komo_kernel::cron::CronFiring {
                    job: CronJobId::from_raw("job-1"),
                    job_version: 3,
                    scheduled_at: NOW - jiff::SignedDuration::from_hours(22),
                    prompt: "把昨天的事说一遍".into(),
                    session: Some(SessionId::from_raw("sess-9")),
                    run: Some(RunId::from_raw("run-9")),
                    status: komo_kernel::cron::FiringStatus::Ok,
                    error: None,
                }),
            },
            // 上一次被跳过了，**原因在同一行**：一个天天被跳过的 Job 不该和一个天天
            // 跑成的 Job 长得一样。
            CronJobStatus {
                job: CronJobId::from_raw("job-2"),
                next_run_at: None,
                last: Some(komo_kernel::cron::CronFiring {
                    job: CronJobId::from_raw("job-2"),
                    job_version: 1,
                    scheduled_at: NOW - jiff::SignedDuration::from_hours(24),
                    prompt: "x".into(),
                    session: None,
                    run: None,
                    status: komo_kernel::cron::FiringStatus::Skipped,
                    error: Some("上一次触发还没结束".into()),
                }),
            },
        ],
        jobs,
    };
    let printed = cron_list(&response, NOW);
    insta_like(
        &printed,
        &[
            "job-1",
            "启用",
            "跳过",
            "总是",
            "还有 2h0m",
            "早报 · 0 9 * * * @Asia/Shanghai",
            "上次",
            "ok",
            "会话 sess-9",
            "job-2",
            "暂停",
            "并行",
            "skipped",
            "上一次触发还没结束",
            "⚠ 时区 Mars/Olympus 解析不了",
        ],
    );
}

/// `notify` 与触发状态在清单里都看得见——`waiting` 尤其：那是任务在**问**，
/// 而一条没人看见的提问等于这个 Job 从此停在那里（§10）。
#[test]
fn a_waiting_firing_says_it_is_waiting_for_a_person() {
    let jobs = vec![CronJob {
        id: CronJobId::from_raw("job-3"),
        name: "夜间整理".into(),
        version: 1,
        trigger: Trigger::Cron {
            expr: "0 3 * * *".into(),
            tz: TimeZone::new("Europe/Berlin"),
        },
        prompt: "整理".into(),
        command: None,
        workdir: None,
        status: JobStatus::Active,
        overlap: OverlapPolicy::Skip,
        model: None,
        effort: None,
        skills: vec![],
        max_rounds: None,
        notify: komo_kernel::cron::NotifyPolicy::OnError,
        next_run_at: Some(NOW + jiff::SignedDuration::from_hours(5)),
        last_error: None,
    }];
    let response = CronListResponse {
        status: vec![CronJobStatus {
            job: CronJobId::from_raw("job-3"),
            next_run_at: jobs[0].next_run_at,
            last: Some(komo_kernel::cron::CronFiring {
                job: CronJobId::from_raw("job-3"),
                job_version: 1,
                scheduled_at: NOW - jiff::SignedDuration::from_hours(19),
                prompt: "整理".into(),
                session: Some(SessionId::from_raw("sess-3")),
                run: Some(RunId::from_raw("run-3")),
                status: komo_kernel::cron::FiringStatus::Waiting,
                error: None,
            }),
        }],
        jobs,
    };
    insta_like(
        &cron_list(&response, NOW),
        &["仅出错", "waiting（在等人）", "会话 sess-3"],
    );
}

/// 命令直跑模式（§10）：`cron list` 要看得出这是命令 Job、命令本身，过长截断。
#[test]
fn a_command_job_shows_its_command_truncated() {
    let long_command = "x".repeat(200);
    let jobs = vec![CronJob {
        id: CronJobId::from_raw("job-4"),
        name: "备份".into(),
        version: 1,
        trigger: Trigger::Cron {
            expr: "0 3 * * *".into(),
            tz: TimeZone::utc(),
        },
        prompt: String::new(),
        command: Some(long_command.clone()),
        workdir: None,
        status: JobStatus::Active,
        overlap: OverlapPolicy::Skip,
        model: None,
        effort: None,
        skills: vec![],
        max_rounds: None,
        notify: Default::default(),
        next_run_at: Some(NOW + jiff::SignedDuration::from_hours(1)),
        last_error: None,
    }];
    let response = CronListResponse {
        status: vec![CronJobStatus {
            job: CronJobId::from_raw("job-4"),
            next_run_at: jobs[0].next_run_at,
            last: None,
        }],
        jobs,
    };
    let printed = cron_list(&response, NOW);
    assert!(printed.contains("[命令]"), "{printed}");
    assert!(
        !printed.contains(&long_command),
        "200 个字符不该原样印出来：{printed}"
    );
    // 命令 Job 不再签授权（2026-10-11 删除审批）：这一行不该再说"已授权 / 未授权"。
    assert!(!printed.contains("授权"), "{printed}");
}

// ---- memory ----

fn memory_item() -> MemoryItem {
    MemoryItem {
        id: MemoryId::from_raw("mem-1"),
        revision: 3,
        content: "喜欢深色主题".into(),
        kind: MemoryKind::Preference,
        scope: MemoryScope::Project {
            project_id: "komo".into(),
        },
        provenance: Provenance::ModelInference,
        confirmation: Confirmation::Unconfirmed,
        state: MemoryState::Candidate,
        evidence: vec![Evidence {
            reference: EvidenceRef::Event {
                session: SessionId::from_raw("sess-1"),
                event: komo_kernel::types::ids::EventId::from_raw("evt-4"),
                seq: Seq(4),
            },
            provenance: Provenance::UserStatement,
            observed_at: NOW,
            extracted_from_run: Some(RunId::from_raw("run-1")),
        }],
        observed_at: NOW - jiff::SignedDuration::from_hours(24 * 3),
        valid_until: None,
        created_at: NOW,
        updated_at: NOW,
        extraction: ExtractionMetadata::new("mem-model", Some(Effort::new("low")), "v1"),
        usage: MemoryUsage {
            count: 5,
            last_used_at: Some(NOW),
            adopted_count: 2,
            last_adopted_at: Some(NOW),
        },
        supersedes: None,
        superseded_by: None,
        application: None,
        applies_when: None,
        belongs_to: None,
    }
}

#[test]
fn a_memory_list_keeps_provenance_and_confirmation_apart() {
    // §9.2：把「模型从用户原话整理」写成「用户确认了模型摘要」是这组类型要挡的事。
    let printed = memory_list(&MemoryListResponse {
        memories: vec![memory_item()],
        degraded: false,
        degraded_reason: None,
        ..Default::default()
    });
    insta_like(
        &printed,
        &["mem-1", "候选", "模型推断", "未确认", "喜欢深色主题"],
    );
}

#[test]
fn a_full_memory_list_is_one_untruncated_line_per_memory() {
    let long = "很长的一条记忆".repeat(20);
    let mut multiline = memory_item();
    multiline.id = MemoryId::from_raw("mem-2");
    multiline.content = "第一行\n\t第二行".into();
    let mut wide = memory_item();
    wide.content = long.clone();
    let printed = memory_list_full(&MemoryListResponse {
        memories: vec![wide, multiline],
        degraded: false,
        degraded_reason: None,
        ..Default::default()
    });
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("mem-1@3\t候选\t模型推断\t未确认\t注入 5 次 · 用上 2 次\t未分类\t-\t-\t{long}")
                .as_str(),
            "mem-2@3\t候选\t模型推断\t未确认\t注入 5 次 · 用上 2 次\t未分类\t-\t-\t第一行 第二行",
        ]
    );
}

#[test]
fn a_degraded_retrieval_says_so_out_loud() {
    let printed = memory_list(&MemoryListResponse {
        memories: vec![],
        degraded: true,
        degraded_reason: Some("向量后端不可用".into()),
        ..Default::default()
    });
    assert!(
        printed.contains("⚠ 检索已降级为关键词：向量后端不可用"),
        "{printed}"
    );
}

#[test]
fn a_memory_show_separates_when_it_was_observed_from_when_it_was_stored() {
    let printed = memory_show(&memory_item());
    insta_like(
        &printed,
        &[
            "mem-1",
            "revision 3",
            "偏好 · 项目 komo",
            "模型推断",
            "未确认",
            "观察    2026-09-13",
            "入库 2026-09-16",
            "mem-model",
            "prompt v1",
            "注入 5 次",
            "用上 2 次",
            "sess-1#4",
        ],
    );
}

#[test]
fn a_memory_show_names_the_supersession_in_both_directions() {
    use komo_kernel::types::memory::SupersededRef;
    let mut item = memory_item();
    item.supersedes = Some(SupersededRef {
        memory: MemoryId::from_raw("mem-old"),
        revision: 2,
    });
    item.superseded_by = Some(SupersededRef {
        memory: MemoryId::from_raw("mem-new"),
        revision: 1,
    });
    let printed = memory_show(&item);
    insta_like(&printed, &["取代了    mem-old@2", "被取代    mem-new@1"]);
}

#[test]
fn an_index_status_without_a_vector_model_says_keyword_only() {
    let printed = memory_index(&MemoryIndexStatus {
        space: None,
        generation: None,
        state: IndexState::Unconfigured,
        coverage: 0.0,
        indexed: 0,
        total: 120,
        errors: vec![],
    });
    assert!(printed.contains("未配置向量模型"), "{printed}");
    assert!(printed.contains("0.0%（0 / 120）"), "{printed}");
}

// ---- config check / doctor ----

fn issues() -> Vec<ConfigIssue> {
    vec![
        ConfigIssue {
            key: KeyPath::new("memory.embedding.base_url"),
            severity: IssueSeverity::Error,
            message: "缺少 base_url".into(),
        },
        ConfigIssue {
            key: KeyPath::new("mcp.servers.linear.tools"),
            severity: IssueSeverity::Warning,
            message: "只读名单里有白名单外的工具".into(),
        },
    ]
}

fn config_response(
    issues: Vec<ConfigIssue>,
    loaded_at: Timestamp,
    mtime: Timestamp,
) -> ConfigCheckResponse {
    ConfigCheckResponse {
        issues,
        loaded_at,
        sources: vec![SourceFile {
            path: PathBuf::from("/home/u/.komo/config.toml"),
            mtime,
        }],
        model_windows: Vec::new(),
    }
}

fn health() -> HealthResponse {
    HealthResponse {
        instance_id: "inst-1".into(),
        version: "0.8.0".into(),
        protocol_version: PROTOCOL_VERSION,
        started_at: NOW,
        data_dir: "/home/u/.komo".into(),
        telemetry: Default::default(),
    }
}

#[test]
fn config_check_locates_every_problem_at_a_key() {
    let printed = config_check(&config_response(issues(), NOW, NOW));
    insta_like(
        &printed,
        &[
            "错误  memory.embedding.base_url: 缺少 base_url",
            "警告  mcp.servers.linear.tools: 只读名单里有白名单外的工具",
            "1 个错误——这份配置不会被装上",
            &format!("当前配置装载于 {}", stamp(NOW)),
        ],
    );
}

#[test]
fn config_check_with_only_warnings_does_not_claim_the_config_is_rejected() {
    let printed = config_check(&config_response(vec![issues()[1].clone()], NOW, NOW));
    assert!(printed.contains("1 个警告，没有错误"), "{printed}");
    assert!(!printed.contains("不会被装上"), "{printed}");
}

#[test]
fn config_check_on_a_clean_config_says_so() {
    let printed = config_check(&config_response(vec![], NOW, NOW));
    assert!(printed.starts_with("配置校验通过"), "{printed}");
}

#[test]
fn config_check_calls_out_a_file_edited_after_the_config_was_loaded() {
    let printed = config_check(&config_response(
        vec![],
        NOW,
        NOW + jiff::SignedDuration::from_mins(5),
    ));
    assert!(printed.contains("⚠ 文件改了但没装上"), "{printed}");
}

#[test]
fn a_reload_names_the_keys_that_changed_without_their_values() {
    let printed = config_reload(&ConfigReloadResponse {
        changed: vec![
            KeyPath::new("model.model"),
            KeyPath::new("start_only.listen"),
        ],
        start_only: vec![KeyPath::new("start_only.listen")],
        warnings: vec![issues()[1].clone()],
        mcp: vec![],
    });
    insta_like(
        &printed,
        &[
            "2 个键变化",
            "model.model",
            // §3 第 4 步：不静默忽略，也不假装已生效。
            "只在启动时生效",
            "komo gateway restart",
            "警告  mcp.servers.linear.tools",
        ],
    );
    // 只出键名，不出值。
    assert!(!printed.contains("127.0.0.1"), "{printed}");
}

/// 重载不等握手：每台 MCP 服务器报此刻的状态。
#[test]
fn a_reload_reports_each_mcp_server_state() {
    use komo_kernel::protocol::http::{McpServerState, McpServerStatus};
    let printed = config_reload(&ConfigReloadResponse {
        changed: vec![KeyPath::new("mcp.servers.gh")],
        mcp: vec![
            McpServerStatus {
                name: "gh".into(),
                state: McpServerState::Connecting,
                detail: None,
            },
            McpServerStatus {
                name: "jira".into(),
                state: McpServerState::Failed,
                detail: Some("起不来".into()),
            },
        ],
        ..Default::default()
    });
    insta_like(
        &printed,
        &["MCP 服务器", "gh", "连接中", "jira", "失败  起不来"],
    );
    assert!(!printed.contains("komo gateway restart"), "{printed}");
}

/// 重连等握手：每台报连完之后的状态，连上了就说工具从下一条 Run 起可用。
#[test]
fn a_reconnect_reports_each_server_after_the_handshake() {
    let printed = mcp_reconnect(&McpReconnectResponse {
        servers: vec![
            McpServerStatus {
                name: "devops".into(),
                state: McpServerState::Connected,
                detail: None,
            },
            McpServerStatus {
                name: "jira".into(),
                state: McpServerState::Failed,
                detail: Some("握手失败".into()),
            },
        ],
    });
    insta_like(
        &printed,
        &[
            "MCP 服务器已重连",
            "devops",
            "已连上",
            "jira",
            "失败  握手失败",
            "下一条 Run",
        ],
    );
    assert_eq!(
        mcp_reconnect(&McpReconnectResponse::default()),
        "config.toml 里没有配置 MCP 服务器"
    );
}

#[test]
fn a_reload_that_changed_nothing_says_so() {
    let printed = config_reload(&ConfigReloadResponse::default());
    assert_eq!(printed, "配置已重新装载，没有键变化");
}

#[test]
fn a_rejected_reload_prints_the_keys_and_says_the_old_config_stands() {
    let error = crate::error::ClientError::from_body(
        400,
        r#"{"error":{"code":"config_invalid","message":"缺少 base_url","keys":["memory.embedding.base_url"]}}"#,
    );
    let printed = config_error(&error);
    insta_like(
        &printed,
        &[
            "缺少 base_url",
            "memory.embedding.base_url",
            "运行中的 Gateway 保留原配置",
        ],
    );
}

#[test]
fn doctor_calls_out_a_file_that_was_edited_after_the_config_was_loaded() {
    // §3：两者不一致就是「文件改了但没装上」。
    let printed = doctor(
        &health(),
        Some(&config_response(
            issues(),
            NOW,
            NOW + jiff::SignedDuration::from_mins(5),
        )),
    );
    insta_like(
        &printed,
        &[
            "实例      inst-1",
            &format!("配置装载  {}", stamp(NOW)),
            &format!("mtime {}", stamp(NOW + jiff::SignedDuration::from_mins(5))),
            "⚠ 文件改了但没装上：/home/u/.komo/config.toml",
            "komo config reload",
            // 上一次校验错误一并印出来。
            "上一次校验",
            "memory.embedding.base_url",
        ],
    );
}

#[test]
fn doctor_is_quiet_about_staleness_when_the_file_has_not_moved() {
    let printed = doctor(
        &health(),
        Some(&config_response(
            vec![],
            NOW,
            NOW - jiff::SignedDuration::from_mins(1),
        )),
    );
    assert!(!printed.contains("没装上"), "{printed}");
    assert!(!printed.contains("上一次校验"), "{printed}");
}

#[test]
fn doctor_without_a_snapshot_says_it_could_not_get_one() {
    let printed = doctor(&health(), None);
    assert!(printed.contains("取不到当前快照"), "{printed}");
}

/// 逐条断言输出里该出现的片段——比整段字面量的快照耐改，坏掉时也说得清哪一条没了。
fn insta_like(printed: &str, fragments: &[&str]) {
    for fragment in fragments {
        assert!(
            printed.contains(fragment),
            "少了「{fragment}」：\n{printed}"
        );
    }
}

// ---- stamp ----

#[test]
fn a_stamp_is_wall_clock_in_the_given_zone_with_its_offset() {
    let shanghai = jiff::tz::TimeZone::fixed(jiff::tz::offset(8));
    assert_eq!(
        stamp_in(
            "2026-09-25T06:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &shanghai
        ),
        "2026-09-25 14:00:00 +08:00"
    );
    assert_eq!(
        stamp_in(
            "2026-09-25T06:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &jiff::tz::TimeZone::UTC
        ),
        "2026-09-25 06:00:00 +00:00"
    );
}

#[test]
fn a_stamp_takes_the_offset_of_its_own_instant_across_dst() {
    let new_york = jiff::tz::TimeZone::get("America/New_York").unwrap();
    assert_eq!(
        stamp_in(
            "2026-07-01T16:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &new_york
        ),
        "2026-07-01 12:00:00 -04:00"
    );
    assert_eq!(
        stamp_in(
            "2026-12-01T17:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            &new_york
        ),
        "2026-12-01 12:00:00 -05:00"
    );
}

#[test]
fn config_check_lists_window_sources_and_hints_for_unknown() {
    let mut response = config_response(Vec::new(), NOW, NOW);
    response.model_windows = vec![
        ModelWindow {
            alias: "a".into(),
            window: Some(100_000),
            source: WindowSource::Config,
            detail: None,
        },
        ModelWindow {
            alias: "b".into(),
            window: Some(500_000),
            source: WindowSource::Provider,
            detail: None,
        },
        ModelWindow {
            alias: "c".into(),
            window: None,
            source: WindowSource::Unknown,
            detail: Some("provider 没有报告".into()),
        },
    ];
    let printed = config_check(&response);
    assert!(printed.contains("100000（配置）"), "{printed}");
    assert!(printed.contains("500000（provider）"), "{printed}");
    assert!(printed.contains("未知（provider 没有报告）"), "{printed}");
    assert!(
        printed.contains("model.<alias>.context_window"),
        "{printed}"
    );
}

// ---- memory consolidate ----

#[test]
fn a_consolidation_report_shows_members_actions_reasons_and_authorization() {
    use komo_kernel::protocol::http::{
        ConsolidateActionReport, ConsolidateGroupReport, ConsolidateMember,
    };
    let id = |raw: &str| MemoryId::from_raw(raw);
    let response = MemoryConsolidateResponse {
        applied: false,
        groups: vec![ConsolidateGroupReport {
            scope: MemoryScope::Personal,
            members: vec![
                ConsolidateMember {
                    memory: id("m-1"),
                    revision: 2,
                },
                ConsolidateMember {
                    memory: id("m-2"),
                    revision: 1,
                },
            ],
            actions: vec![
                ConsolidateActionReport {
                    action: ConsolidateAction::Merge {
                        keep: id("m-1"),
                        absorb: vec![id("m-2")],
                    },
                    reason: "同一件事".into(),
                    outcome: ConsolidateOutcome::Executed,
                    executed_as: None,
                    note: None,
                },
                ConsolidateActionReport {
                    action: ConsolidateAction::Supersede {
                        old: id("m-1"),
                        by: id("m-2"),
                    },
                    reason: "新答案".into(),
                    outcome: ConsolidateOutcome::Downgraded,
                    executed_as: Some(ConsolidateAction::Contest {
                        a: id("m-1"),
                        b: id("m-2"),
                    }),
                    note: Some("降级为 contest".into()),
                },
            ],
            status: ConsolidateGroupStatus::Judged,
            detail: None,
        }],
        unchanged_groups: 3,
        deferred_groups: 1,
    };
    let text = memory_consolidate(&response);
    assert!(text.contains("预演，将整理 1 组；成员没变而跳过 3 组；留给下次 1 组"));
    assert!(text.contains("· m-1@2"));
    assert!(text.contains("[执行] 合并 保留 m-1@2，并入 m-2@1｜同一件事"));
    assert!(text.contains("[降级]"));
    assert!(text.contains("实际：冲突 m-1@2 与 m-2@1"));
    assert!(text.contains("加 --apply"));
}

#[test]
fn memory_search_lists_conventions_apart_from_clues_with_usage_and_condition() {
    use komo_kernel::protocol::http::MemoryListResponse;
    use komo_kernel::types::memory::{MemoryApplication, MemoryItem};

    let item = |id: &str,
                content: &str,
                application: Option<MemoryApplication>,
                when: Option<&str>| {
        let mut item: MemoryItem = serde_json::from_value(serde_json::json!({
                "id": id, "revision": 1, "content": content, "kind": "preference",
                "scope": {"kind": "personal"}, "provenance": "user_statement",
                "confirmation": "unconfirmed", "state": "active",
                "observed_at": "2026-09-17T08:00:00Z", "created_at": "2026-09-17T08:00:00Z",
                "updated_at": "2026-09-17T08:00:00Z",
                "extraction": {"model": "m", "effort": {"kind": "provider_default"}, "prompt_version": "v1"}
            }))
            .expect("样例条目");
        item.application = application;
        item.applies_when = when.map(str::to_string);
        item
    };
    let response = MemoryListResponse {
        memories: vec![
            item(
                "m-1",
                "查日志用 sls",
                Some(MemoryApplication::Reference),
                None,
            ),
            item(
                "m-2",
                "发布工单 Platform 默认选 saas",
                Some(MemoryApplication::Convention),
                Some("创建发布工单时"),
            ),
        ],
        degraded: false,
        degraded_reason: None,
        ..Default::default()
    };
    let out = memory_search(&response);
    let conventions = out.find("约定").expect("约定组");
    let clues = out.find("线索").expect("线索组");
    assert!(conventions < clues, "{out}");
    let line = out
        .lines()
        .find(|line| line.starts_with("m-2@1"))
        .expect("约定行");
    assert!(line.contains("\tconvention\t创建发布工单时\t"), "{line}");
    let line = out
        .lines()
        .find(|line| line.starts_with("m-1@1"))
        .expect("线索行");
    assert!(line.contains("\treference\t-\t"), "{line}");
    assert!(
        out.find("m-2@1").unwrap() < out.find("m-1@1").unwrap(),
        "约定先列：{out}"
    );

    let empty = MemoryListResponse {
        memories: vec![],
        degraded: false,
        degraded_reason: None,
        ..Default::default()
    };
    assert_eq!(memory_search(&empty), "没有匹配的记忆");
}

/// 带模式的检索结果在 `id@版本` 之后多一列分数，前面一行说明它对应哪个门槛：keyword / vector
/// 只写那一臂；hybrid 两臂都写，不在名单里的写「未命中」，降级没跑的写「未跑」；没分数的写 `-`。
#[test]
fn memory_search_shows_the_arm_scores_that_match_the_thresholds() {
    use komo_kernel::protocol::http::MemoryListResponse;
    use komo_kernel::types::memory::{ArmScore, RetrievalMode};

    let mut other = memory_item();
    other.id = MemoryId::from_raw("mem-2");
    let score = |id: &str, keyword: Option<f32>, vector: Option<f32>| ArmScore {
        id: MemoryId::from_raw(id),
        keyword,
        vector,
        passed: vec![],
    };
    let response = |mode, degraded, arm_scores| MemoryListResponse {
        memories: vec![memory_item(), other.clone()],
        degraded,
        mode: Some(mode),
        arm_scores,
        ..Default::default()
    };
    let line = |out: &str, id: &str| {
        out.lines()
            .find(|line| line.starts_with(id))
            .unwrap_or_else(|| panic!("{id}：{out}"))
            .to_string()
    };

    let out = memory_search(&response(
        RetrievalMode::Keyword,
        false,
        vec![score("mem-1", Some(0.6826), None)],
    ));
    assert!(out.contains("min_keyword_score"), "{out}");
    assert!(
        line(&out, "mem-1@3").starts_with("mem-1@3\t关键词 0.683\t候选\t"),
        "{out}"
    );
    assert!(
        line(&out, "mem-2@3").starts_with("mem-2@3\t分数 -\t候选\t"),
        "{out}"
    );

    let out = memory_search(&response(
        RetrievalMode::Vector,
        false,
        vec![score("mem-1", None, Some(0.71))],
    ));
    assert!(out.contains("min_similarity"), "{out}");
    assert!(
        line(&out, "mem-1@3").starts_with("mem-1@3\t余弦 0.710\t"),
        "{out}"
    );

    let out = memory_search(&response(
        RetrievalMode::Hybrid,
        false,
        vec![
            score("mem-1", Some(0.5), None),
            score("mem-2", None, Some(0.8)),
        ],
    ));
    assert!(
        line(&out, "mem-1@3").starts_with("mem-1@3\t关键词 0.500 · 余弦 未命中\t"),
        "{out}"
    );
    assert!(
        line(&out, "mem-2@3").starts_with("mem-2@3\t关键词 未命中 · 余弦 0.800\t"),
        "{out}"
    );
    assert!(!out.contains("未跑"), "{out}");

    let out = memory_search(&response(
        RetrievalMode::Hybrid,
        true,
        vec![score("mem-1", Some(0.5), None)],
    ));
    assert!(out.starts_with("⚠ 检索已降级"), "{out}");
    assert!(
        line(&out, "mem-1@3").starts_with("mem-1@3\t关键词 0.500 · 余弦 未跑\t"),
        "{out}"
    );

    // 不带模式（清单、旧 Gateway）：列与 `--full` 一样，没有分数列和说明。
    let out = memory_search(&MemoryListResponse {
        memories: vec![memory_item()],
        ..Default::default()
    });
    assert!(!out.contains("分数"), "{out}");
    assert!(
        line(&out, "mem-1@3").starts_with("mem-1@3\t候选\t"),
        "{out}"
    );
}

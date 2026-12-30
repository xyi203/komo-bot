//! 四个工具回给模型的文字：一行一条，没有表头和对齐空格。

use std::collections::HashMap;

use jiff::Timestamp;
use komo_kernel::protocol::bot_message::BotPeer;
use komo_kernel::protocol::http::{
    AutomationDetail, AutomationRun, AutomationSummary, ItemDetail, ItemListResponse, ItemNote,
    JobSummary, NoteKind, TaskSource, TaskState, TaskSummary, VaultResponse,
};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::item::Item;
use komo_kernel::types::memory::{EvidenceRef, Provenance};

use super::stamp;

/// 事项清单。
pub(super) fn item_list(response: &ItemListResponse) -> String {
    if response.items.is_empty() {
        return "没有事项".into();
    }
    response
        .items
        .iter()
        .map(|item| {
            let mut line = item_line(item);
            if let Some(question) = response
                .attention
                .get(item.id.as_str())
                .and_then(|attention| attention.question.as_ref())
            {
                line.push_str(&format!(
                    " · 等你：#{} {}",
                    question.id,
                    flat(&question.body)
                ));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 一条评论一行：`  q2 12-03 14:22 用户 … `。
fn note_line(note: &ItemNote) -> String {
    let who = match note.kind {
        NoteKind::Answer => "用户答复",
        NoteKind::Question => "提问",
        NoteKind::Report => "worker 交回",
        NoteKind::Note => "备注",
    };
    let mut line = format!(
        "  #{} {} · {who} · {}",
        note.id,
        stamp(note.created_at),
        flat(&note.body)
    );
    if !note.options.is_empty() {
        let options: Vec<String> = note
            .options
            .iter()
            .map(|option| {
                if note.recommend.as_deref() == Some(option.as_str()) {
                    format!("{option}（推荐）")
                } else {
                    option.clone()
                }
            })
            .collect();
        line.push_str(&format!(" · 选项：{}", options.join(" / ")));
    }
    if let Some(of) = &note.answer_of {
        line.push_str(&format!(" · 答 #{of}"));
    }
    line
}

/// 一条一行，写操作的回执也是这一行。
pub(super) fn item_line(item: &Item) -> String {
    let mut parts = vec![format!(
        "{}@{} {} {}",
        item.id,
        item.revision,
        item.status,
        flat(&item.title)
    )];
    if let Some(done_means) = &item.done_means {
        parts.push(format!("完成标准：{}", flat(done_means)));
    }
    if !item.links.is_empty() {
        parts.push(format!("关联 {}", item.links.len()));
    }
    parts.join(" · ")
}

/// 一条事项的详情。
pub(super) fn item_show(detail: &ItemDetail) -> String {
    let item = &detail.item;
    let mut out = vec![
        format!("Item  {}  (revision {})", item.id, item.revision),
        format!("标题    {}", item.title),
        format!("状态    {}", item.status),
    ];
    if let Some(attention) = &detail.attention
        && let Some(question) = &attention.question
    {
        out.push(format!("等你    #{} {}", question.id, flat(&question.body)));
    }
    out.push(format!(
        "完成标准 {}",
        item.done_means.as_deref().unwrap_or("（没写）")
    ));
    if let Some(description) = &item.description {
        out.push(format!("说明    {description}"));
    }
    if let Some(assignee) = &item.assignee {
        out.push(format!("负责人  {assignee}"));
    }
    if item.links.is_empty() {
        out.push("关联    （无）".into());
    } else {
        out.push("关联".into());
        out.extend(item.links.iter().map(|link| format!("  {link}")));
    }
    if detail.automations.is_empty() {
        out.push("定时    （无；用 tools.task 的 schedule 带上 item 登记）".into());
    } else {
        out.push("定时".into());
        out.extend(detail.automations.iter().map(|automation| {
            format!(
                "  #{} {} · 「{}」 · {}",
                automation.id,
                automation.state,
                flat(&automation.title),
                automation.schedule
            )
        }));
    }
    if let Some(overview) = &detail.overview {
        match &overview.chat {
            Some(chat) => out.push(format!(
                "对话    {}（会话 {}）",
                flat(&chat.title),
                chat.session
            )),
            None => out.push("对话    （没有绑定支线；结果与提问发到主对话）".into()),
        }
        if !overview.notes.is_empty() {
            out.push("评论（最近 10 条）".into());
            let skip = overview.notes.len().saturating_sub(10);
            out.extend(overview.notes.iter().skip(skip).map(note_line));
        }
        if overview.activity.is_empty() {
            out.push("活动    （还没有为它做过事）".into());
        } else {
            out.push("活动".into());
            for entry in &overview.activity {
                let task = &entry.task;
                let mut line = format!(
                    "  {} · {} · 会话 {}",
                    stamp(task.started_at),
                    state_word(task.state),
                    task.session
                );
                if entry.waiting.is_some() {
                    line.push_str(" · 在等你");
                }
                out.push(line);
            }
        }
    }
    let mut times = format!(
        "创建    {}   更新 {}",
        stamp(item.created_at),
        stamp(item.updated_at)
    );
    if let Some(closed) = item.closed_at {
        times.push_str(&format!("   结案 {}", stamp(closed)));
    }
    out.push(times);
    if item.evidence.is_empty() {
        out.push("证据    （无）".into());
    } else {
        out.push("证据".into());
        for evidence in &item.evidence {
            // Agent 的核对说明不是用户原话，也不是推断出来的记忆：标成"Agent 核对"，不印来源。
            let source = match evidence.reference {
                EvidenceRef::Check { .. } => "不是用户原话",
                _ => provenance(evidence.provenance),
            };
            out.push(format!(
                "  {} · {} · {}",
                evidence_ref(&evidence.reference),
                source,
                stamp(evidence.observed_at)
            ));
        }
    }
    out.join("\n")
}

/// 停下一个任务的回执。
pub(super) fn task_stopped(task: &TaskSummary) -> String {
    format!(
        "#{} 「{}」已停下（现在{}）",
        task.handle,
        flat(&task.title),
        state_word(task.state)
    )
}

fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Running => "进行中",
        TaskState::Waiting => "等你",
        TaskState::Returned => "已交回",
        TaskState::Idle => "空闲",
        TaskState::Archived => "已归档",
        TaskState::Deleted => "已删除",
    }
}

/// 一行里不留换行与制表符：一行一条始终成立（入库时已拒换行，这里只兜旧数据）。
fn flat(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
}

fn evidence_ref(reference: &EvidenceRef) -> String {
    match reference {
        EvidenceRef::Event {
            session,
            event,
            seq,
        } => format!("{session}#{seq}（{event}）"),
        EvidenceRef::Memos {
            instance,
            record_id,
            ..
        } => format!("memos {instance}/{record_id}"),
        EvidenceRef::Check { session, run, note } => {
            format!("Agent 核对「{note}」（{session} 的 Run {run}）")
        }
    }
}

fn provenance(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::UserStatement => "用户原话",
        Provenance::ToolObservation => "工具观察",
        Provenance::ModelInference => "模型推断",
    }
}

/// 派出任务的那个会话。
pub(super) struct Dispatcher {
    pub handle: String,
    pub title: String,
    pub main: bool,
}

/// 派出去的任务。对话与定时会话也在同一份清单里，不是任务。
pub(super) fn is_worker(task: &TaskSummary) -> bool {
    task.source == TaskSource::Dispatched
}

pub(super) fn worker(
    task: &TaskSummary,
    me: &SessionId,
    dispatchers: &HashMap<SessionId, Dispatcher>,
) -> String {
    let mut line = format!(
        "#{} {} · 「{}」",
        task.handle,
        state_word(task.state),
        flat(&task.title)
    );
    if let Some(by) = &task.dispatched_by {
        line.push_str(&match dispatchers.get(by) {
            _ if by == me => " · 你派的".into(),
            Some(found) if found.main => " · 由主对话派".into(),
            Some(found) => format!(" · 由 #{}「{}」派", found.handle, flat(&found.title)),
            None => format!(" · 由会话 {by} 派"),
        });
    }
    if let Some(rounds) = task.rounds {
        line.push_str(&format!(" · {rounds} 轮"));
    }
    if task.jobs > 0 {
        line.push_str(&format!(" · {} 个后台作业", task.jobs));
    }
    line
}

/// 目标不是派出去的任务时，说清它是什么。
pub(super) fn not_a_worker(target: &TaskSummary, me: &SessionId) -> Option<String> {
    if &target.session == me {
        return Some(format!(
            "#{} 就是你现在所在的会话，不是派出去的任务",
            target.handle
        ));
    }
    let what = match target.source {
        TaskSource::Dispatched => return None,
        TaskSource::Conversation => "对话",
        TaskSource::Cron => "定时会话",
    };
    Some(format!(
        "#{}「{}」是{what}，不是派出去的任务",
        target.handle,
        flat(target.title.trim())
    ))
}

/// 一个转后台的命令：两行，命令缩进在下一行。
pub(super) fn job(job: &JobSummary, now: Timestamp) -> String {
    let state = match (job.state.as_str(), &job.reason) {
        ("ended", Some(reason)) => format!("已结束（{reason}）"),
        ("ended", None) => "已结束".into(),
        ("starting", _) => "启动中".into(),
        _ => "运行中".into(),
    };
    let mut line = format!("#{} {state}", job.handle);
    if let Some(end) = job
        .ended_at
        .or_else(|| (job.state != "ended").then_some(now))
    {
        line.push_str(&format!(
            " · 已跑 {}",
            komo_kernel::types::task::duration_words(end - job.started_at)
        ));
    }
    line.push_str(&format!(" · 「{}」", flat(&job.title)));
    if let Some(detail) = &job.detail {
        line.push_str(&format!(" · {detail}"));
    }
    format!("{line}\n  {}", flat(&job.command))
}

pub(super) fn automation_line(automation: &AutomationSummary) -> String {
    let mut line = format!(
        "#{} {}{} {} · 「{}」 · {}",
        automation.id,
        automation.kind,
        if automation.builtin { " [内置]" } else { "" },
        automation.state,
        flat(&automation.title),
        automation.schedule
    );
    if let Some(next) = automation.next {
        line.push_str(&format!(" · 下一次 {next}"));
    }
    if let Some(item) = &automation.item {
        line.push_str(&format!(" · 事项 {item}"));
    }
    line
}

/// 详情里带上最近几次触发。
const RECENT_RUNS: usize = 10;

pub(super) fn automation(detail: &AutomationDetail, runs: &[AutomationRun]) -> String {
    let mut out = vec![automation_line(&detail.summary)];
    out.extend(detail.origin.clone());
    if let Some(precheck) = &detail.precheck {
        out.push(format!("预检：{precheck}"));
    }
    if detail.trigger_once {
        out.push("条件等待：预检第一次通过就触发一次，然后结束".into());
    }
    if let Some(until) = detail.until {
        out.push(format!("截止：{until}"));
    }
    if !detail.prompt.trim().is_empty() {
        out.push(detail.prompt.clone());
    }
    if !runs.is_empty() {
        out.push("最近触发".into());
    }
    out.extend(runs.iter().take(RECENT_RUNS).map(|run| {
        let mut line = format!("  {} {}", run.at, run.status);
        if let Some(session) = &run.session {
            line.push_str(&format!(" · 会话 {session}"));
        }
        if let Some(error) = &run.error {
            line.push_str(&format!(" · {error}"));
        }
        line
    }));
    out.join("\n")
}

pub(super) fn peer(peer: &BotPeer) -> String {
    let mut line = format!("{}（{}）", peer.name, peer.id);
    if !peer.card.is_empty() {
        line.push_str(&format!("：{}", peer.card));
    }
    if !peer.accepts {
        line.push_str("（不接受其他 bot 的消息）");
    }
    line
}

pub(super) fn secrets(response: &VaultResponse) -> String {
    if response.secrets.is_empty() {
        return "没有能用的密钥".into();
    }
    let lines = response.secrets.iter().map(|secret| {
        let mut line = secret.name.clone();
        if !secret.note.is_empty() {
            line.push_str(&format!("  {}", secret.note));
        }
        if secret.sealed {
            line.push_str("（打不开了，要用户重新填）");
        }
        line
    });
    lines.collect::<Vec<_>>().join("\n")
}

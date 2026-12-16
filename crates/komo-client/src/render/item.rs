//! `komo goal` / `komo area` 的输出（`docs/goals.md` §4）。
//!
//! 清单一条一行：`id@版本 状态 标题`，目标另带下一步（等待中带在等什么）、截止日期与
//! 「已超期」，领域另带标准。Agent 经 bash 读它，所以一行就是一条，没有表头和对齐空格。
//! 超期按响应里 Gateway 的今天读（`Item::is_overdue`），不按本机时区再算。

use std::collections::HashMap;

use jiff::civil::Date;
use komo_kernel::protocol::http::{
    ItemDetail, ItemDisplay, ItemListResponse, ItemNote, ItemNoteReply, ItemStatus, NoteKind,
    TaskListResponse, TaskSource, TaskState, TaskSummary,
};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::item::{Item, ItemKind, ItemState};

use super::{evidence_ref, provenance, schedule_brief, schedule_lines, stamp};

/// `komo goal list` / `komo area list`。
pub fn item_list(response: &ItemListResponse) -> String {
    if response.items.is_empty() {
        return "没有事项".into();
    }
    response
        .items
        .iter()
        .map(|item| {
            let status = response.status.get(item.id.as_str());
            let mut line = item_line(item, response.today);
            if let Some(status) = status {
                line = with_display(&line, item, status);
                if let Some(question) = &status.question {
                    line.push_str(&format!(
                        " · 等你：#{} {}",
                        question.id,
                        flat(&question.body)
                    ));
                }
                if status.no_wake {
                    line.push_str(" · ⚠ 无唤醒");
                }
            }
            if let Some(schedule) = response
                .schedules
                .iter()
                .find(|schedule| schedule.job.id.as_str() == item.id.as_str())
            {
                line.push_str(" · ");
                line.push_str(&schedule_brief(&schedule.job));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 读出来的展示状态。
fn display_word(display: ItemDisplay) -> &'static str {
    match display {
        ItemDisplay::Planned => "planned",
        ItemDisplay::InProgress => "in-progress",
        ItemDisplay::Waiting => "waiting",
        ItemDisplay::Stale => "stale",
        ItemDisplay::NeedsYou => "needs-you",
        ItemDisplay::Parked => "parked",
        ItemDisplay::Done => "done",
        ItemDisplay::Canceled => "canceled",
        ItemDisplay::Retired => "retired",
    }
}

/// 把行里的存储状态换成展示状态（`id@版本 状态 标题` 的第二段）。
fn with_display(line: &str, item: &Item, status: &ItemStatus) -> String {
    let stored = format!("{}@{} {} ", item.id, item.revision, item.state);
    match line.strip_prefix(&stored) {
        Some(rest) => format!(
            "{}@{} {} {rest}",
            item.id,
            item.revision,
            display_word(status.display)
        ),
        None => line.to_owned(),
    }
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

/// `komo item note|ask|answer` 的回执：一句话，第二行 `handle=…`。
pub fn note_reply(reply: &ItemNoteReply) -> String {
    format!("{}\nhandle={}", reply.text, reply.note.id)
}

/// 一条一行。写命令（add / next / done …）的回执也是这一行。
pub fn item_line(item: &Item, today: Date) -> String {
    let mut parts = vec![format!(
        "{}@{} {} {}",
        item.id,
        item.revision,
        item.state,
        flat(&item.title)
    )];
    match item.kind {
        ItemKind::Goal => {
            match (&item.waiting_for, &item.next) {
                (Some(waiting), _) if item.state == ItemState::Waiting => {
                    parts.push(format!("在等：{}", flat(waiting)))
                }
                (_, Some(next)) => parts.push(format!("下一步：{}", flat(next))),
                _ => {}
            }
            if let Some(due) = item.due {
                parts.push(format!("截止 {due}"));
            }
            if item.is_overdue(today) {
                parts.push("已超期".into());
            }
        }
        ItemKind::Area => {
            if let Some(standard) = &item.standard {
                parts.push(format!("标准：{}", flat(standard)));
            }
        }
    }
    if !item.triggers.is_empty() {
        parts.push(format!("触发器 {}", item.triggers.len()));
    }
    parts.join(" · ")
}

/// 写命令的回执。结案时多几行：归档了几条线索，以及名下仍在生效的约定——约定不因结案失效，
/// 由 Agent 转给用户问去向（`docs/goals.md` §6）；还挂着的触发器没有自动删，交给操作者定去留（§8）。
pub fn item_changed(detail: &ItemDetail) -> String {
    let mut out = vec![item_line(&detail.item, detail.today)];
    if let Some(schedule) = &detail.schedule {
        out.push(schedule_brief(&schedule.job));
    }
    if let Some(fired) = &detail.fired {
        out.push(format!(
            "已手动触发：run {}（会话 {}）；这一次不算定时触发，不推进槽位",
            fired.run, fired.session
        ));
    }
    if !detail.still_linked.is_empty() {
        out.push(format!(
            "仍挂着 {} 个触发器（没有自动删除；不再需要就 `komo {} unlink`）：",
            detail.still_linked.len(),
            detail.item.kind
        ));
        out.extend(detail.still_linked.iter().map(|t| format!("  {t}")));
    }
    out.join("\n")
}

/// `komo goal show` / `komo area show`。
pub fn item_show(detail: &ItemDetail) -> String {
    let item = &detail.item;
    let state = if item.is_overdue(detail.today) {
        format!("{}（已超期）", item.state)
    } else {
        item.state.to_string()
    };
    let state = match &detail.status {
        Some(status) if display_differs(status, item) => {
            format!("{state}（{}）", display_word(status.display))
        }
        _ => state,
    };
    let mut out = vec![
        format!(
            "{}  {}  (revision {})",
            item.kind.label(),
            item.id,
            item.revision
        ),
        format!("标题    {}", item.title),
        format!("状态    {state}"),
    ];
    if let Some(status) = &detail.status {
        if status.no_wake {
            out.push("⚠       没有有效的唤醒：没有东西会叫醒它，komo automation create --after … 再 komo item wait --wake".into());
        }
        if let Some(question) = &status.question {
            out.push(format!("等你    #{} {}", question.id, flat(&question.body)));
        }
    }
    match item.kind {
        ItemKind::Goal => {
            out.push(format!(
                "完成标准 {}",
                item.done_means.as_deref().unwrap_or("（没写）")
            ));
            out.push(format!(
                "下一步  {}",
                item.next.as_deref().unwrap_or("（无）")
            ));
            if let Some(waiting) = &item.waiting_for {
                out.push(format!("在等    {waiting}"));
            }
            out.push(format!(
                "截止    {}",
                item.due
                    .map(|due| due.to_string())
                    .unwrap_or_else(|| "（无）".into())
            ));
        }
        ItemKind::Area => out.push(format!(
            "标准    {}",
            item.standard.as_deref().unwrap_or("（无）")
        )),
    }
    if let Some(description) = &item.description {
        out.push(format!("说明    {description}"));
    }
    match &detail.schedule {
        Some(schedule) => {
            out.push("定时".into());
            out.extend(
                schedule_lines(schedule, jiff::Timestamp::now())
                    .into_iter()
                    .map(|line| format!("  {line}")),
            );
        }
        None => out.push("定时    （无）".into()),
    }
    if item.triggers.is_empty() {
        out.push("触发器  （无）".into());
    } else {
        out.push("触发器".into());
        out.extend(item.triggers.iter().map(|t| format!("  {t}")));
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
        if !overview.monitors.is_empty() {
            out.push("监听".into());
            out.extend(overview.monitors.iter().map(|monitor| {
                format!(
                    "  #{} {} · {}",
                    monitor.handle,
                    flat(&monitor.title),
                    monitor.state
                )
            }));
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
                komo_kernel::types::memory::EvidenceRef::Check { .. } => "不是用户原话",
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

/// 展示状态与存储状态不是同一个词（waiting / done / parked 同名，不重复写）。
fn display_differs(status: &ItemStatus, item: &Item) -> bool {
    display_word(status.display) != item.state.as_str()
}

/// `komo task stop` 的回执。
pub fn task_stopped(task: &TaskSummary) -> String {
    format!(
        "#{} 「{}」已停下（现在{}）",
        task.handle,
        flat(&task.title),
        state_word(task.state)
    )
}

/// 派出 worker 的那个会话，`komo worker list` 每行标「由 #短号「标题」派」用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatcher {
    /// 短号（不带 `#`）；拿不到（比如主对话）就是 `None`。
    pub handle: Option<String>,
    pub title: String,
    /// 主对话：没有短号时写「主对话」。
    pub main: bool,
}

/// `/v1/tasks` 本身就列着对话、定时会话与 worker：从里面认出派出方，省得再一个个去查。
/// 主对话、已归档没列出来的派出方不在里面，由调用方补上。
pub fn dispatchers_in(response: &TaskListResponse) -> HashMap<SessionId, Dispatcher> {
    response
        .tasks
        .iter()
        .map(|task| {
            (
                task.session.clone(),
                Dispatcher {
                    handle: Some(task.handle.clone()),
                    title: task.title.clone(),
                    main: false,
                },
            )
        })
        .collect()
}

/// worker 是别的会话用 `komo worker start` 派出去的会话（`source == dispatched`，DESIGN.md「对话与 worker」）。
/// 对话（用户开的、群与话题的）不是；定时触发的会话归「运行记录」，也不是——它们没有派出方，
/// `komo worker status` / `send` 也认不出它们。
pub fn is_worker(task: &TaskSummary) -> bool {
    task.source == TaskSource::Dispatched
}

/// `komo worker list`：只列 worker（[`is_worker`]），一个一行，
/// `#短号 状态 · 「标题」 · 你派的 | 由 #短号「标题」派 · N 轮 · M 个监听`。
/// `me` 是调用方所在的会话（Run 里的 `KOMO_SESSION`；终端里没有，就不标「你派的」）。
pub fn worker_list(
    response: &TaskListResponse,
    me: Option<&SessionId>,
    dispatchers: &HashMap<SessionId, Dispatcher>,
) -> String {
    let lines: Vec<String> = response
        .tasks
        .iter()
        .filter(|task| is_worker(task))
        .map(|task| {
            let mut line = format!(
                "#{} {} · 「{}」",
                task.handle,
                state_word(task.state),
                flat(&task.title)
            );
            if let Some(by) = &task.dispatched_by {
                line.push_str(" · ");
                line.push_str(&dispatched_by(by, me, dispatchers));
            }
            if let Some(rounds) = task.rounds {
                line.push_str(&format!(" · {rounds} 轮"));
            }
            if task.monitors > 0 {
                line.push_str(&format!(" · {} 个监听", task.monitors));
            }
            line
        })
        .collect();
    if lines.is_empty() {
        return "没有 worker".into();
    }
    lines.join("\n")
}

fn dispatched_by(
    by: &SessionId,
    me: Option<&SessionId>,
    dispatchers: &HashMap<SessionId, Dispatcher>,
) -> String {
    if me == Some(by) {
        return "你派的".into();
    }
    let Some(dispatcher) = dispatchers.get(by) else {
        return format!("由会话 {by} 派");
    };
    let title = flat(dispatcher.title.trim());
    match (&dispatcher.handle, title.is_empty()) {
        (Some(handle), false) => format!("由 #{handle}「{title}」派"),
        (Some(handle), true) if dispatcher.main => format!("由 #{handle}（主对话）派"),
        (Some(handle), true) => format!("由 #{handle} 派"),
        (None, _) if dispatcher.main => "由主对话派".into(),
        (None, false) => format!("由「{title}」派"),
        (None, true) => format!("由会话 {by} 派"),
    }
}

/// `komo worker stop` 在 Run 里先核对目标是不是 worker：是调用方自己所在的会话、或是对话 / 定时会话时
/// 给出拒绝的话（与 `worker status` / `send` 认不出时同一套说法），是 worker 就 `None`。
pub fn not_a_worker(target: &TaskSummary, me: &SessionId) -> Option<String> {
    not_a_worker_for(target, Some(me))
}

/// [`not_a_worker`]，`me` 可缺（终端里没有所在的会话，就不认「就是你自己」）。
/// `komo worker archive|unarchive|delete` 用它：对话、定时会话不归这几条命令管。
pub fn not_a_worker_for(target: &TaskSummary, me: Option<&SessionId>) -> Option<String> {
    let title = match flat(target.title.trim()) {
        title if title.is_empty() => String::new(),
        title => format!("「{title}」"),
    };
    if Some(&target.session) == me {
        return Some(format!(
            "#{} 就是你现在所在的会话，不是 worker",
            target.handle
        ));
    }
    match target.source {
        TaskSource::Dispatched => None,
        TaskSource::Conversation => Some(format!("#{}{title} 是对话，不是 worker", target.handle)),
        TaskSource::Cron => Some(format!("#{}{title} 是定时会话，不是 worker", target.handle)),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use komo_kernel::types::ids::{CronJobId, ItemId};
    use komo_kernel::types::item::{ItemTrigger, NewItem};

    const T0: Timestamp = jiff::Timestamp::constant(1793260800, 0) /* 2026-10-29T08:00:00Z */;

    fn goal(id: &str, state: ItemState) -> Item {
        let mut item = NewItem {
            kind: ItemKind::Goal,
            title: "这周把 owl 的发布观察做完".into(),
            next: Some("看 AB 组的 5xx".into()),
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
            done_means: Some("线上 5xx 低于 0.1%".into()),
        }
        .build(ItemId::from_raw(id), T0)
        .unwrap();
        item.state = state;
        if state == ItemState::Waiting {
            item.waiting_for = Some("SRE 审批".into());
            item.revision = 2;
        }
        item
    }

    fn area() -> Item {
        NewItem {
            kind: ItemKind::Area,
            title: "告警值班轮换".into(),
            next: None,
            due: None,
            standard: Some("每周一前完成".into()),
            done_means: None,
        }
        .build(ItemId::from_raw("a-1"), T0)
        .unwrap()
    }

    /// 一条一行：目标带下一步 / 在等什么、截止与已超期，领域带标准。
    #[test]
    fn an_item_list_is_one_line_per_item() {
        let response = ItemListResponse {
            schedules: vec![],
            waiting: Default::default(),
            status: Default::default(),
            asks: Vec::new(),
            items: vec![
                goal("g-1", ItemState::Active),
                goal("g-2", ItemState::Waiting),
                area(),
            ],
            today: jiff::civil::date(2026, 11, 2),
        };
        assert_eq!(
            item_list(&response),
            "g-1@1 active 这周把 owl 的发布观察做完 · 下一步：看 AB 组的 5xx · 截止 2026-11-01 · 已超期\n\
             g-2@2 waiting 这周把 owl 的发布观察做完 · 在等：SRE 审批 · 截止 2026-11-01 · 已超期\n\
             a-1@1 active 告警值班轮换 · 标准：每周一前完成"
        );
        // 截止当天不算超期；结案的不算。
        let on_time = ItemListResponse {
            schedules: vec![],
            waiting: Default::default(),
            status: Default::default(),
            asks: Vec::new(),
            items: vec![goal("g-1", ItemState::Active), goal("g-3", ItemState::Done)],
            today: jiff::civil::date(2026, 11, 1),
        };
        assert!(!item_list(&on_time).contains("已超期"));
        assert_eq!(
            item_list(&ItemListResponse {
                schedules: vec![],
                waiting: Default::default(),
                status: Default::default(),
                asks: Vec::new(),
                items: vec![],
                today: jiff::civil::date(2026, 11, 1)
            }),
            "没有事项"
        );
    }

    #[test]
    fn an_item_detail_shows_every_field_and_the_overdue_mark() {
        let detail = ItemDetail {
            schedule: None,
            fired: None,
            overview: None,
            status: None,
            item: goal("g-2", ItemState::Waiting),
            today: jiff::civil::date(2026, 11, 2),
            still_linked: Vec::new(),
        };
        let shown = item_show(&detail);
        assert!(shown.starts_with("目标  g-2  (revision 2)"), "{shown}");
        assert!(shown.contains("状态    waiting（已超期）"), "{shown}");
        assert!(shown.contains("在等    SRE 审批"), "{shown}");
        assert!(shown.contains("截止    2026-11-01"), "{shown}");
        assert!(shown.contains("证据    （无）"), "{shown}");
        assert!(shown.contains("触发器  （无）"), "{shown}");
        let area = item_show(&ItemDetail {
            schedule: None,
            fired: None,
            overview: None,
            status: None,
            item: area(),
            today: jiff::civil::date(2026, 11, 2),
            still_linked: Vec::new(),
        });
        assert!(area.contains("标准    每周一前完成"), "{area}");
        assert!(!area.contains("截止"), "{area}");
    }

    /// 挂着触发器的事项：show 逐条列，list 行只带个数；结案的回执提醒仍挂着的。
    #[test]
    fn linked_triggers_are_listed_counted_and_reminded_on_close() {
        let mut item = goal("g-3", ItemState::Done);
        item.triggers = vec![
            ItemTrigger::cron(CronJobId::from_raw("job-1")),
            ItemTrigger::parse_monitor("sess-1:#3f2a").unwrap(),
        ];
        let today = jiff::civil::date(2026, 11, 2);
        let detail = ItemDetail {
            schedule: None,
            fired: None,
            overview: None,
            status: None,
            item: item.clone(),
            today,
            still_linked: item.triggers.clone(),
        };
        let shown = item_show(&detail);
        assert!(
            shown.contains("触发器\n  cron job-1\n  monitor sess-1:#3f2a"),
            "{shown}"
        );
        assert!(item_line(&item, today).ends_with(" · 触发器 2"));
        let receipt = item_changed(&detail);
        let lines: Vec<&str> = receipt.lines().collect();
        assert_eq!(lines.len(), 4, "{receipt}");
        assert!(lines[1].contains("仍挂着 2 个触发器"), "{receipt}");
        assert_eq!(lines[2], "  cron job-1");
        // 没有挂着的：回执还是一行。
        let plain = ItemDetail {
            schedule: None,
            fired: None,
            overview: None,
            status: None,
            still_linked: Vec::new(),
            ..detail
        };
        assert_eq!(item_changed(&plain).lines().count(), 1);
    }

    fn task(
        session: &str,
        handle: &str,
        title: &str,
        source: TaskSource,
        by: Option<&str>,
    ) -> TaskSummary {
        TaskSummary {
            session: SessionId::from_raw(session),
            handle: handle.into(),
            title: title.into(),
            state: TaskState::Running,
            outcome: None,
            source,
            dispatched_by: by.map(SessionId::from_raw),
            started_at: T0,
            ended_at: None,
            rounds: None,
            monitors: 0,
            goals: Vec::new(),
            last_message: None,
        }
    }

    /// 2026-12-10 的现场：用户开的对话 #kz161b 也在 `/v1/tasks` 里（`source = conversation`），旧的
    /// `worker list` 把它当 worker 列出来，模型以为是别人派的、和自己重复的 worker。
    fn incident() -> TaskListResponse {
        TaskListResponse {
            tasks: vec![
                task(
                    "01a25f73",
                    "kz161b",
                    "借鉴pi的codemode api()工具查找",
                    TaskSource::Conversation,
                    None,
                ),
                task(
                    "01a26001",
                    "k3x9qa",
                    "改 codemode api()",
                    TaskSource::Dispatched,
                    Some("01a25f73"),
                ),
                task(
                    "01a26002",
                    "p7m2rt",
                    "每天早上看告警",
                    TaskSource::Cron,
                    None,
                ),
                task(
                    "01a26003",
                    "w4n8ze",
                    "查 ZFS 温度",
                    TaskSource::Dispatched,
                    Some("01a20000"),
                ),
                task(
                    "01a26004",
                    "c5d6ef",
                    "给 owl 写周报",
                    TaskSource::Dispatched,
                    Some("01a19999"),
                ),
            ],
            next_cursor: None,
        }
    }

    #[test]
    fn the_worker_list_shows_only_dispatched_workers_and_who_sent_them() {
        let response = incident();
        let mut dispatchers = dispatchers_in(&response);
        // 主对话不在 `/v1/tasks` 里，由命令行查会话补上。
        dispatchers.insert(
            SessionId::from_raw("01a20000"),
            Dispatcher {
                handle: None,
                title: "主对话".into(),
                main: true,
            },
        );

        // 在对话 #kz161b 的 Run 里看：它自己不在清单里，它派的标「你派的」。
        let me = SessionId::from_raw("01a25f73");
        assert_eq!(
            worker_list(&response, Some(&me), &dispatchers),
            "#k3x9qa 进行中 · 「改 codemode api()」 · 你派的\n\
             #w4n8ze 进行中 · 「查 ZFS 温度」 · 由主对话派\n\
             #c5d6ef 进行中 · 「给 owl 写周报」 · 由会话 01a19999 派"
        );

        // 终端里（没有 KOMO_SESSION）：不标「你派的」，只标派出方。
        let terminal = worker_list(&response, None, &dispatchers);
        assert!(
            terminal.starts_with(
                "#k3x9qa 进行中 · 「改 codemode api()」 · 由 #kz161b「借鉴pi的codemode api()工具查找」派"
            ),
            "{terminal}"
        );
        assert!(!terminal.contains("你派的"), "{terminal}");
        for line in terminal.lines() {
            assert!(!line.starts_with("#kz161b"), "对话不是 worker：{line}");
            assert!(!line.starts_with("#p7m2rt"), "定时会话不是 worker：{line}");
        }
    }

    #[test]
    fn a_list_with_only_conversations_and_cron_runs_has_no_workers() {
        let mut response = incident();
        response.tasks.retain(|task| !is_worker(task));
        assert_eq!(response.tasks.len(), 2);
        assert_eq!(worker_list(&response, None, &HashMap::new()), "没有 worker");
        assert_eq!(
            worker_list(&TaskListResponse::default(), None, &HashMap::new()),
            "没有 worker"
        );
    }

    #[test]
    fn the_dispatcher_label_falls_back_when_the_title_or_handle_is_missing() {
        let by = SessionId::from_raw("s-1");
        let label = |dispatcher: Dispatcher| {
            let map = HashMap::from([(by.clone(), dispatcher)]);
            dispatched_by(&by, None, &map)
        };
        assert_eq!(
            label(Dispatcher {
                handle: Some("ab12cd".into()),
                title: "  ".into(),
                main: false
            }),
            "由 #ab12cd 派"
        );
        assert_eq!(
            label(Dispatcher {
                handle: Some("ab12cd".into()),
                title: String::new(),
                main: true
            }),
            "由 #ab12cd（主对话）派"
        );
        assert_eq!(
            label(Dispatcher {
                handle: None,
                title: "支线\n对话".into(),
                main: false
            }),
            "由「支线 对话」派"
        );
        assert_eq!(dispatched_by(&by, None, &HashMap::new()), "由会话 s-1 派");
    }

    #[test]
    fn stopping_from_a_run_names_what_the_target_really_is() {
        let response = incident();
        let me = SessionId::from_raw("01a25f73");
        let row = |handle: &str| {
            response
                .tasks
                .iter()
                .find(|task| task.handle == handle)
                .unwrap()
        };
        assert_eq!(
            not_a_worker(row("kz161b"), &me).as_deref(),
            Some("#kz161b 就是你现在所在的会话，不是 worker")
        );
        let elsewhere = SessionId::from_raw("01a00000");
        assert_eq!(
            not_a_worker(row("kz161b"), &elsewhere).as_deref(),
            Some("#kz161b「借鉴pi的codemode api()工具查找」 是对话，不是 worker")
        );
        assert_eq!(
            not_a_worker(row("p7m2rt"), &me).as_deref(),
            Some("#p7m2rt「每天早上看告警」 是定时会话，不是 worker")
        );
        assert_eq!(not_a_worker(row("k3x9qa"), &me), None);
        assert_eq!(not_a_worker(row("w4n8ze"), &me), None);
        // worker 在自己的 Run 里也不能停自己。
        let worker = SessionId::from_raw("01a26001");
        assert_eq!(
            not_a_worker(row("k3x9qa"), &worker).as_deref(),
            Some("#k3x9qa 就是你现在所在的会话，不是 worker")
        );
    }
}

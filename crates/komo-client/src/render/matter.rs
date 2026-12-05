//! `komo goal` / `komo area` 的输出（`docs/goals.md` §4）。
//!
//! 清单一条一行：`id@版本 状态 标题`，目标另带下一步（等待中带在等什么）、截止日期与
//! 「已超期」，领域另带标准。Agent 经 bash 读它，所以一行就是一条，没有表头和对齐空格。
//! 超期按响应里 Gateway 的今天读（`Matter::is_overdue`），不按本机时区再算。

use jiff::civil::Date;
use komo_kernel::protocol::http::{
    MatterDetail, MatterListResponse, TaskListResponse, TaskState, TaskSummary,
};
use komo_kernel::types::matter::{Matter, MatterKind, MatterState};

use super::{evidence_ref, provenance, schedule_brief, schedule_lines, stamp};

/// `komo goal list` / `komo area list`。
pub fn matter_list(response: &MatterListResponse) -> String {
    if response.matters.is_empty() {
        return "没有事项".into();
    }
    response
        .matters
        .iter()
        .map(|matter| {
            let mut line = matter_line(matter, response.today);
            if let Some(schedule) = response
                .schedules
                .iter()
                .find(|schedule| schedule.job.id.as_str() == matter.id.as_str())
            {
                line.push_str(" · ");
                line.push_str(&schedule_brief(&schedule.job));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 一条一行。写命令（add / next / done …）的回执也是这一行。
pub fn matter_line(matter: &Matter, today: Date) -> String {
    let mut parts = vec![format!(
        "{}@{} {} {}",
        matter.id,
        matter.revision,
        matter.state,
        flat(&matter.title)
    )];
    match matter.kind {
        MatterKind::Goal => {
            match (&matter.waiting_for, &matter.next) {
                (Some(waiting), _) if matter.state == MatterState::Waiting => {
                    parts.push(format!("在等：{}", flat(waiting)))
                }
                (_, Some(next)) => parts.push(format!("下一步：{}", flat(next))),
                _ => {}
            }
            if let Some(due) = matter.due {
                parts.push(format!("截止 {due}"));
            }
            if matter.is_overdue(today) {
                parts.push("已超期".into());
            }
        }
        MatterKind::Area => {
            if let Some(standard) = &matter.standard {
                parts.push(format!("标准：{}", flat(standard)));
            }
        }
    }
    if !matter.triggers.is_empty() {
        parts.push(format!("触发器 {}", matter.triggers.len()));
    }
    parts.join(" · ")
}

/// 写命令的回执。结案时多几行：归档了几条线索，以及名下仍在生效的约定——约定不因结案失效，
/// 由 Agent 转给用户问去向（`docs/goals.md` §6）；还挂着的触发器没有自动删，交给操作者定去留（§8）。
pub fn matter_changed(detail: &MatterDetail) -> String {
    let mut out = vec![matter_line(&detail.matter, detail.today)];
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
            detail.matter.kind
        ));
        out.extend(detail.still_linked.iter().map(|t| format!("  {t}")));
    }
    out.join("\n")
}

/// `komo goal show` / `komo area show`。
pub fn matter_show(detail: &MatterDetail) -> String {
    let matter = &detail.matter;
    let state = if matter.is_overdue(detail.today) {
        format!("{}（已超期）", matter.state)
    } else {
        matter.state.to_string()
    };
    let mut out = vec![
        format!(
            "{}  {}  (revision {})",
            matter.kind.label(),
            matter.id,
            matter.revision
        ),
        format!("标题    {}", matter.title),
        format!("状态    {state}"),
    ];
    match matter.kind {
        MatterKind::Goal => {
            out.push(format!(
                "下一步  {}",
                matter.next.as_deref().unwrap_or("（无）")
            ));
            if let Some(waiting) = &matter.waiting_for {
                out.push(format!("在等    {waiting}"));
            }
            out.push(format!(
                "截止    {}",
                matter
                    .due
                    .map(|due| due.to_string())
                    .unwrap_or_else(|| "（无）".into())
            ));
        }
        MatterKind::Area => out.push(format!(
            "标准    {}",
            matter.standard.as_deref().unwrap_or("（无）")
        )),
    }
    if let Some(description) = &matter.description {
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
    if matter.triggers.is_empty() {
        out.push("触发器  （无）".into());
    } else {
        out.push("触发器".into());
        out.extend(matter.triggers.iter().map(|t| format!("  {t}")));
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
        if overview.activity.is_empty() {
            out.push("活动    （还没有为它做过事）".into());
        } else {
            out.push("活动".into());
            for item in &overview.activity {
                let task = &item.task;
                let mut line = format!(
                    "  {} · {} · 会话 {}",
                    stamp(task.started_at),
                    state_word(task.state),
                    task.session
                );
                if item.waiting.is_some() {
                    line.push_str(" · 在等你");
                }
                out.push(line);
            }
        }
    }
    let mut times = format!(
        "创建    {}   更新 {}",
        stamp(matter.created_at),
        stamp(matter.updated_at)
    );
    if let Some(closed) = matter.closed_at {
        times.push_str(&format!("   结案 {}", stamp(closed)));
    }
    out.push(times);
    if matter.evidence.is_empty() {
        out.push("证据    （无）".into());
    } else {
        out.push("证据".into());
        for evidence in &matter.evidence {
            out.push(format!(
                "  {} · {} · {}",
                evidence_ref(&evidence.reference),
                provenance(evidence.provenance),
                stamp(evidence.observed_at)
            ));
        }
    }
    out.join("\n")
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

/// `komo worker list`：一个 worker 一行，`#短号 状态 · 「标题」 · N 轮 · M 个监听`。
pub fn worker_list(response: &TaskListResponse) -> String {
    if response.tasks.is_empty() {
        return "没有 worker".into();
    }
    response
        .tasks
        .iter()
        .map(|task| {
            let mut line = format!(
                "#{} {} · 「{}」",
                task.handle,
                state_word(task.state),
                flat(&task.title)
            );
            if let Some(rounds) = task.rounds {
                line.push_str(&format!(" · {rounds} 轮"));
            }
            if task.monitors > 0 {
                line.push_str(&format!(" · {} 个监听", task.monitors));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Running => "进行中",
        TaskState::Waiting => "等你",
        TaskState::Returned => "已交回",
        TaskState::Idle => "空闲",
        TaskState::Archived => "已归档",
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
    use komo_kernel::types::ids::{CronJobId, MatterId};
    use komo_kernel::types::matter::{MatterTrigger, NewMatter};

    const T0: Timestamp = jiff::Timestamp::constant(1793260800, 0) /* 2026-10-29T08:00:00Z */;

    fn goal(id: &str, state: MatterState) -> Matter {
        let mut matter = NewMatter {
            kind: MatterKind::Goal,
            title: "这周把 owl 的发布观察做完".into(),
            next: Some("看 AB 组的 5xx".into()),
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
        }
        .build(MatterId::from_raw(id), T0)
        .unwrap();
        matter.state = state;
        if state == MatterState::Waiting {
            matter.waiting_for = Some("SRE 审批".into());
            matter.revision = 2;
        }
        matter
    }

    fn area() -> Matter {
        NewMatter {
            kind: MatterKind::Area,
            title: "告警值班轮换".into(),
            next: None,
            due: None,
            standard: Some("每周一前完成".into()),
        }
        .build(MatterId::from_raw("a-1"), T0)
        .unwrap()
    }

    /// 一条一行：目标带下一步 / 在等什么、截止与已超期，领域带标准。
    #[test]
    fn a_matter_list_is_one_line_per_matter() {
        let response = MatterListResponse {
            schedules: vec![],
            waiting: Default::default(),
            matters: vec![
                goal("g-1", MatterState::Active),
                goal("g-2", MatterState::Waiting),
                area(),
            ],
            today: jiff::civil::date(2026, 11, 2),
        };
        assert_eq!(
            matter_list(&response),
            "g-1@1 active 这周把 owl 的发布观察做完 · 下一步：看 AB 组的 5xx · 截止 2026-11-01 · 已超期\n\
             g-2@2 waiting 这周把 owl 的发布观察做完 · 在等：SRE 审批 · 截止 2026-11-01 · 已超期\n\
             a-1@1 active 告警值班轮换 · 标准：每周一前完成"
        );
        // 截止当天不算超期；结案的不算。
        let on_time = MatterListResponse {
            schedules: vec![],
            waiting: Default::default(),
            matters: vec![
                goal("g-1", MatterState::Active),
                goal("g-3", MatterState::Done),
            ],
            today: jiff::civil::date(2026, 11, 1),
        };
        assert!(!matter_list(&on_time).contains("已超期"));
        assert_eq!(
            matter_list(&MatterListResponse {
                schedules: vec![],
                waiting: Default::default(),
                matters: vec![],
                today: jiff::civil::date(2026, 11, 1)
            }),
            "没有事项"
        );
    }

    #[test]
    fn a_matter_detail_shows_every_field_and_the_overdue_mark() {
        let detail = MatterDetail {
            schedule: None,
            fired: None,
            overview: None,
            matter: goal("g-2", MatterState::Waiting),
            today: jiff::civil::date(2026, 11, 2),
            still_linked: Vec::new(),
        };
        let shown = matter_show(&detail);
        assert!(shown.starts_with("目标  g-2  (revision 2)"), "{shown}");
        assert!(shown.contains("状态    waiting（已超期）"), "{shown}");
        assert!(shown.contains("在等    SRE 审批"), "{shown}");
        assert!(shown.contains("截止    2026-11-01"), "{shown}");
        assert!(shown.contains("证据    （无）"), "{shown}");
        assert!(shown.contains("触发器  （无）"), "{shown}");
        let area = matter_show(&MatterDetail {
            schedule: None,
            fired: None,
            overview: None,
            matter: area(),
            today: jiff::civil::date(2026, 11, 2),
            still_linked: Vec::new(),
        });
        assert!(area.contains("标准    每周一前完成"), "{area}");
        assert!(!area.contains("截止"), "{area}");
    }

    /// 挂着触发器的事项：show 逐条列，list 行只带个数；结案的回执提醒仍挂着的。
    #[test]
    fn linked_triggers_are_listed_counted_and_reminded_on_close() {
        let mut matter = goal("g-3", MatterState::Done);
        matter.triggers = vec![
            MatterTrigger::cron(CronJobId::from_raw("job-1")),
            MatterTrigger::parse_monitor("sess-1:#3f2a").unwrap(),
        ];
        let today = jiff::civil::date(2026, 11, 2);
        let detail = MatterDetail {
            schedule: None,
            fired: None,
            overview: None,
            matter: matter.clone(),
            today,
            still_linked: matter.triggers.clone(),
        };
        let shown = matter_show(&detail);
        assert!(
            shown.contains("触发器\n  cron job-1\n  monitor sess-1:#3f2a"),
            "{shown}"
        );
        assert!(matter_line(&matter, today).ends_with(" · 触发器 2"));
        let receipt = matter_changed(&detail);
        let lines: Vec<&str> = receipt.lines().collect();
        assert_eq!(lines.len(), 4, "{receipt}");
        assert!(lines[1].contains("仍挂着 2 个触发器"), "{receipt}");
        assert_eq!(lines[2], "  cron job-1");
        // 没有挂着的：回执还是一行。
        let plain = MatterDetail {
            schedule: None,
            fired: None,
            overview: None,
            still_linked: Vec::new(),
            ..detail
        };
        assert_eq!(matter_changed(&plain).lines().count(), 1);
    }
}

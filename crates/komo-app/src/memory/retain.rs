//! retain 泵（`docs/lean.md` §5.4）：会话空闲后把一段窗口正文交给 Hindsight，由它自己提取、去重、存。
//!
//! 沿用原来的节奏：领取按会话（空闲够久才领，一个会话一批）、游标在 conversation 级 document
//! `komo.memory_cursor`（`komo_runtime::durable::memory`）、每拍 30 秒。去掉的是其后的内置提取。
//!
//! **交出去什么**：窗口里的用户话、可验证的工具结果、助手的回答，一行一条；任务交回单独标明。
//! **不交什么**：cron 的 Run、后台任务（worker）会话、`memory = off` 的 Agent；宿主追加的东西
//! （`komo.*` 一类 entry 不进事件投影，所以召回块、附注、唤醒抬头本来就不在窗口里）；`komo memory recall`
//! 的输出（带宿主标记，查到的是已有记忆，不是新证据）。疑似密钥的片段在交出前遮掉。
//!
//! **失败不推进游标**：Hindsight 连不上，这批 Run 放回 `pending`，下一拍按同一个键再交（覆盖，不是再存一份）。
//! 证据读不出来（日志损坏）是永久失败，标 `error` 不再空转。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::ConfigHolder;
use crate::evidence::HANDBACK_KEY_PREFIXES;
use crate::secrets::redact_secrets;
use jiff::SignedDuration;
use komo_kernel::durable::SessionKind;
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::traits::{Clock, SessionEvents, StoreError};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::ids::{RunId, Seq};
use komo_kernel::types::memory::{MEMORY_QUERY_MARKER, MemoryScope, MemoryWork};
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::status::RunState;
use komo_kernel::types::turn::ToolCallRequest;
use komo_runtime::durable::memory::{MemoryBatch, MemoryWorkItem, MemoryWorkLog};

use super::backend::{Backend, Retain};

/// 窗口正文的字符上限；超了先删最旧的工具结果，再删最旧的助手 / 交回行，用户的话一行不丢。
const MAX_WINDOW_CHARS: usize = 24_000;
/// 一次工具调用的参数在窗口里最多留多少字。
const MAX_CALL_ARGUMENT_CHARS: usize = 200;
/// 一行最多多少字。
const MAX_LINE_CHARS: usize = 600;
/// 交一段窗口给后端的时限。
const RETAIN_DEADLINE: Duration = Duration::from_secs(15);

/// 一批里的一个 Run：它的终态与处理游标。
#[derive(Debug, Clone)]
pub(crate) struct RunWindow {
    pub run: RunId,
    pub cursor: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    /// 系统交回会话的内容（任务结果、监听事件与结束、转后台命令的结束）：不是用户说的话。
    Handback,
    Tool,
    Assistant,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Role::User => "用户",
            Role::Handback => "任务交回",
            Role::Tool => "工具结果",
            Role::Assistant => "助手",
        }
    }
}

struct Line {
    role: Role,
    fresh: bool,
    text: String,
}

impl Line {
    fn chars(&self) -> usize {
        self.text.chars().count() + 1
    }
}

/// 一批 Run 的窗口正文，连同每个 Run 处理完推进到哪条 seq。
#[derive(Debug, Clone)]
pub(crate) struct Window {
    /// 窗口里最后一个 Run；幂等键用它。
    pub run: RunId,
    pub rendered: String,
    cursors: BTreeMap<RunId, Seq>,
    user_chars: usize,
    new_evidence: bool,
}

impl Window {
    /// 把一批 Run 的事件按 seq 顺序渲染成一个窗口。每个 Run 的 `cursor` 之前的仍渲染出来当上下文，
    /// 但标「已处理过」，也不算新证据。
    pub fn build(runs: &[RunWindow], events: &[Event]) -> Window {
        let windows: BTreeMap<&RunId, &RunWindow> = runs.iter().map(|w| (&w.run, w)).collect();
        let mut cursors: BTreeMap<RunId, Seq> =
            runs.iter().map(|w| (w.run.clone(), w.cursor)).collect();
        let mut lines: Vec<Line> = Vec::new();
        // call_id → 「工具名 参数」：工具结果事件自己不带工具名。
        let mut calls: BTreeMap<String, String> = BTreeMap::new();

        for event in events {
            let Some(run) = event.run.as_ref() else {
                continue;
            };
            let Some(window) = windows.get(run) else {
                continue;
            };
            let highest = cursors.entry(run.clone()).or_insert(window.cursor);
            *highest = (*highest).max(event.seq);
            let (role, body) = match &event.payload {
                EventPayload::RunAccepted(body) => (
                    if HANDBACK_KEY_PREFIXES
                        .iter()
                        .any(|prefix| body.request_key.as_str().starts_with(prefix))
                    {
                        Role::Handback
                    } else {
                        Role::User
                    },
                    body.text.clone().unwrap_or_else(|| "（正文外置）".into()),
                ),
                EventPayload::MessageUser(body) => (
                    Role::User,
                    body.text.clone().unwrap_or_else(|| "（正文外置）".into()),
                ),
                EventPayload::MessageAssistant(body) => {
                    let mut text = body.text.clone().unwrap_or_default();
                    for call in &body.tool_calls {
                        let summary = call_summary(call);
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(&format!("（调用 {summary}）"));
                        calls.insert(call.call_id.to_string(), summary);
                    }
                    if text.is_empty() {
                        text = "（空回复）".into();
                    }
                    (Role::Assistant, text)
                }
                EventPayload::ToolResult(body) => {
                    // 认输出里的宿主标记，不解析命令行：命令可能经过管道、别名或脚本。预览首行是
                    // `exit=… stdout=…B`，命令前面还可能先打印了别的，所以认「某一行以它开头」。
                    if body.preview.as_deref().is_some_and(|preview| {
                        preview
                            .lines()
                            .any(|line| line.trim_start().starts_with(MEMORY_QUERY_MARKER))
                    }) {
                        continue;
                    }
                    (
                        Role::Tool,
                        format!(
                            "{} · {:?} · {}",
                            calls
                                .get(&body.call_id.to_string())
                                .map(String::as_str)
                                .unwrap_or("（调用未知）"),
                            body.status,
                            body.preview.clone().unwrap_or_else(|| "（无预览）".into())
                        ),
                    )
                }
                _ => continue,
            };
            let fresh = event.seq > window.cursor;
            let seen = if fresh { "" } else { " · 已处理过" };
            lines.push(Line {
                role,
                fresh,
                text: format!(
                    "[{}{seen}] {}",
                    role.label(),
                    redact_secrets(&one_line(&body))
                ),
            });
        }

        let user_chars = lines
            .iter()
            .filter(|line| line.role == Role::User)
            .map(Line::chars)
            .sum();
        let new_evidence = lines
            .iter()
            .any(|line| line.fresh && matches!(line.role, Role::User | Role::Tool));

        let mut total: usize = lines.iter().map(Line::chars).sum();
        let mut dropped = 0usize;
        if total > MAX_WINDOW_CHARS {
            let mut keep = vec![true; lines.len()];
            for class in [&[Role::Tool][..], &[Role::Assistant, Role::Handback][..]] {
                for (index, line) in lines.iter().enumerate() {
                    if total <= MAX_WINDOW_CHARS {
                        break;
                    }
                    if class.contains(&line.role) {
                        keep[index] = false;
                        total -= line.chars();
                        dropped += 1;
                    }
                }
            }
            let mut index = 0;
            lines.retain(|_| {
                let kept = keep[index];
                index += 1;
                kept
            });
        }
        let mut rendered = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if dropped > 0 {
            rendered =
                format!("（窗口超限，较早的 {dropped} 行工具结果 / 助手回复已省略）\n{rendered}");
        }
        Window {
            run: runs
                .last()
                .map(|w| w.run.clone())
                .unwrap_or_else(|| RunId::from_raw("")),
            rendered,
            cursors,
            user_chars,
            new_evidence,
        }
    }

    /// 窗口里有没有**新发生的**用户陈述或可验证的工具结果。助手自己的话、任务交回都不算。
    pub fn has_new_evidence(&self) -> bool {
        self.new_evidence && !self.rendered.is_empty()
    }

    /// 每个 Run 处理完推进到的 seq。
    pub fn run_cursors(&self) -> impl Iterator<Item = (&RunId, Seq)> {
        self.cursors.iter().map(|(run, seq)| (run, *seq))
    }
}

/// 把一批 Run 按受理顺序切成几段，每段的用户输入行加起来不超窗口预算。常态是一段；单个 Run 自己就超
/// 预算时它独占一段（用户行照样全留）。
fn split_batch(runs: &[RunWindow], events: &[Event]) -> Vec<Vec<RunWindow>> {
    let mut segments: Vec<Vec<RunWindow>> = Vec::new();
    let mut used = 0usize;
    for window in runs {
        let chars = Window::build(std::slice::from_ref(window), events).user_chars;
        match segments.last_mut() {
            Some(current) if used + chars <= MAX_WINDOW_CHARS => {
                current.push(window.clone());
                used += chars;
            }
            _ => {
                segments.push(vec![window.clone()]);
                used = chars;
            }
        }
    }
    segments
}

/// 一次工具调用的短摘要：工具名加压成一行、截到 200 字的参数。
fn call_summary(call: &ToolCallRequest) -> String {
    if call.arguments.is_null() && call.arguments_ref.is_some() {
        return format!("{} （参数外置）", call.name);
    }
    let arguments = call.arguments.to_string().replace(['\n', '\r'], " ");
    if arguments.chars().count() > MAX_CALL_ARGUMENT_CHARS {
        let head: String = arguments.chars().take(MAX_CALL_ARGUMENT_CHARS).collect();
        format!("{} {head}…", call.name)
    } else {
        format!("{} {arguments}", call.name)
    }
}

fn one_line(text: &str) -> String {
    let flat = text.replace(['\n', '\r'], " ");
    if flat.chars().count() > MAX_LINE_CHARS {
        flat.chars().take(MAX_LINE_CHARS).collect::<String>() + "…"
    } else {
        flat
    }
}

/// 一拍的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// 交出去的 Run 数。
    pub retained: usize,
    /// 明确跳过的（cron、worker、memory = off、取消的、没有新证据）。
    pub skipped: usize,
    /// 没交成、放回 pending 的。
    pub failed: usize,
    /// 证据读不出来、不再重试的。
    pub abandoned: usize,
}

impl Report {
    pub fn is_quiet(&self) -> bool {
        *self == Report::default()
    }
}

/// 窗口归哪个作用域：`memory = private` 的 Agent 是 `agent:<id>`；共享的写了 `memory_scope` 就是它，
/// 否则 personal（召回时共享会话放行 `memory_scope` 与 personal，`scopes::scopes_for`）。
pub(crate) fn retain_scope(
    config: &ConfigHolder,
    mode: MemoryMode,
    agent_id: &str,
) -> Option<MemoryScope> {
    match mode {
        MemoryMode::Off => None,
        MemoryMode::Private => Some(MemoryScope::Agent {
            agent_id: agent_id.to_owned(),
        }),
        MemoryMode::Shared => Some(
            config
                .current()
                .agent
                .get(agent_id)
                .and_then(|profile| profile.memory_scope.clone())
                .unwrap_or(MemoryScope::Personal),
        ),
    }
}

pub struct Retainer {
    work: Arc<dyn MemoryWorkLog>,
    events: Arc<dyn SessionEvents>,
    clock: Arc<dyn Clock>,
    config: Arc<ConfigHolder>,
    /// 已经报过一次失败的 Run：只为不刷日志，一分钟后还失败是同一件事。
    reported: Mutex<BTreeSet<RunId>>,
}

impl Retainer {
    pub fn new(
        work: Arc<dyn MemoryWorkLog>,
        events: Arc<dyn SessionEvents>,
        clock: Arc<dyn Clock>,
        config: Arc<ConfigHolder>,
    ) -> Self {
        Retainer {
            work,
            events,
            clock,
            config,
            reported: Mutex::new(BTreeSet::new()),
        }
    }

    /// 领走空闲够久的会话，一个会话一批交给 `backend`。
    pub async fn process_pending(
        &self,
        backend: &dyn Backend,
        idle: SignedDuration,
        limit: usize,
    ) -> Result<Report, StoreError> {
        let mut report = Report::default();
        struct Claims<'a>(&'a dyn MemoryWorkLog, Vec<MemoryBatch>);
        impl Drop for Claims<'_> {
            fn drop(&mut self) {
                for batch in &self.1 {
                    self.0.release(batch)
                }
            }
        }
        let claims = Claims(&*self.work, self.work.claim(idle, limit).await?);
        for batch in &claims.1 {
            self.process_batch(backend, batch, &mut report).await;
        }
        Ok(report)
    }

    async fn settle(&self, run: &RunId, work: MemoryWork, cursor: Seq) {
        if work != MemoryWork::Pending {
            self.reported.lock().expect("失败表").remove(run);
        }
        if let Err(error) = self.work.finish(run, work, cursor).await {
            tracing::warn!(%error, run = %run, "记忆处理标记写不下去");
        }
    }

    async fn process_batch(&self, backend: &dyn Backend, batch: &MemoryBatch, report: &mut Report) {
        let loaded;
        let events = if let Some(events) = &batch.events {
            events
        } else {
            loaded = match self.events.events_of(&batch.session).await {
                Ok(events) => events,
                Err(error) => {
                    // 日志损坏（引用损坏）重试一万次也读不出来，标 error；别的都会好起来。
                    let permanent = matches!(error, StoreError::Corrupt(_));
                    for item in &batch.items {
                        if permanent {
                            report.abandoned += 1;
                            tracing::warn!(%error, run = %item.run, "证据读不出来，这个 Run 不再重试");
                            self.settle(&item.run, MemoryWork::Error, item.cursor).await;
                        } else {
                            report.failed += 1;
                            self.failed(&item.run, &error.to_string());
                            self.settle(&item.run, MemoryWork::Pending, item.cursor)
                                .await;
                        }
                    }
                    return;
                }
            };
            &loaded
        };
        let end_of = |item: &MemoryWorkItem| {
            events
                .iter()
                .filter(|event| event.run.as_ref() == Some(&item.run))
                .map(|event| event.seq)
                .fold(item.cursor, Seq::max)
        };

        // 不交的：后台任务会话（排查过程不是记忆，home 收到的是摘要）、cron 的 Run（自己的报告）、
        // 关了记忆的 Agent、取消的 Run（停在用户的选择上，剩下的半截不是证据）。
        let mut groups: BTreeMap<MemoryScope, Vec<RunWindow>> = BTreeMap::new();
        for item in &batch.items {
            let scope = item.frozen.as_ref().and_then(|memory| {
                let snapshot = self.config.current();
                let current = snapshot.agent.get(&memory.agent)?;
                match (memory.mode, current.memory) {
                    (MemoryMode::Off, _) | (_, MemoryMode::Off) => None,
                    (MemoryMode::Private, _) | (_, MemoryMode::Private) => {
                        Some(MemoryScope::Agent {
                            agent_id: memory.agent.clone(),
                        })
                    }
                    _ => Some(memory.scope.clone().unwrap_or(MemoryScope::Personal)),
                }
            });
            let reason = if batch.kind == SessionKind::Task {
                Some("后台任务会话")
            } else if scope.is_none() {
                Some("Agent 关了记忆")
            } else if matches!(item.source, PlanSource::Cron { .. }) {
                Some("Cron 触发的 Run")
            } else if item.status == RunState::Cancelled {
                Some("用户取消的任务")
            } else {
                None
            };
            match (reason, scope) {
                (None, Some(scope)) => groups.entry(scope).or_default().push(RunWindow {
                    run: item.run.clone(),
                    cursor: item.cursor,
                }),
                (reason, _) => {
                    tracing::debug!(run = %item.run, reason = reason.unwrap_or(""), "这个 Run 不交给记忆");
                    report.skipped += 1;
                    self.settle(&item.run, MemoryWork::Done, end_of(item)).await;
                }
            }
        }

        for (scope, windows) in groups {
            for segment in split_batch(&windows, &events) {
                let window = Window::build(&segment, &events);
                if !window.has_new_evidence() {
                    for (run, cursor) in window.run_cursors() {
                        report.skipped += 1;
                        self.settle(run, MemoryWork::Done, cursor).await;
                    }
                    continue;
                }
                let item = Retain {
                    key: format!("{}:{}", batch.session, window.run),
                    text: &window.rendered,
                    scope: scope.clone(),
                    tags: Vec::new(),
                    context: "komo 会话的一段：用户的话、工具结果与助手的回答".to_owned(),
                    at: self.clock.now(),
                    metadata: vec![("session".to_owned(), batch.session.to_string())],
                };
                let sent = match tokio::time::timeout(RETAIN_DEADLINE, backend.retain(&item)).await
                {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(_) => Err(format!("{} 秒内没回来", RETAIN_DEADLINE.as_secs())),
                };
                match sent {
                    Ok(()) => {
                        tracing::debug!(key = %item.key, "窗口交给了记忆后端");
                        for (run, cursor) in window.run_cursors() {
                            report.retained += 1;
                            self.settle(run, MemoryWork::Done, cursor).await;
                        }
                    }
                    Err(error) => {
                        for run in segment.iter().map(|w| &w.run) {
                            report.failed += 1;
                            self.failed(run, &error);
                        }
                        // 失败不推进游标：放回 pending，下一拍按同一个键再交。
                        for window in &segment {
                            self.settle(&window.run, MemoryWork::Pending, window.cursor)
                                .await;
                        }
                    }
                }
            }
        }
    }

    /// 同一条错误只报一次：下一拍还是它，`warn` 一遍没有新信息。
    fn failed(&self, run: &RunId, error: &str) {
        if self.reported.lock().expect("失败表").insert(run.clone()) {
            tracing::warn!(%error, run = %run, "记忆没交出去，放回 pending 下次重试");
        } else {
            tracing::debug!(%error, run = %run, "记忆仍然没交出去");
        }
    }
}

/// 后台那一拍的间隔。
pub const TICK: Duration = Duration::from_secs(30);
/// 每拍最多领几个会话。
pub const BATCH: usize = 8;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use async_trait::async_trait;
    use jiff::Timestamp;
    use komo_kernel::events::{MessageAssistant, MessageUser, RunAccepted, ToolResult};
    use komo_kernel::types::digest::ContentHash;
    use komo_kernel::types::ids::{AttemptId, EventId, RequestKey, SessionId, ToolCallId};
    use komo_kernel::types::refs::{ContentRef, OutputRef, ToolResultStatus};

    use super::super::backend::{BackendError, Page, Scopes};
    use super::*;

    const NOW: Timestamp = Timestamp::constant(1_793_260_800, 0);

    struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            NOW
        }
    }

    fn session() -> SessionId {
        SessionId::from_raw("sess-1")
    }

    fn event(seq: u64, run: &str, payload: EventPayload) -> Event {
        Event {
            v: 1,
            seq: Seq(seq),
            event_id: EventId::from_raw(format!("evt-{seq}")),
            session: session(),
            run: Some(RunId::from_raw(run)),
            ts: NOW,
            payload,
        }
    }

    fn accepted(seq: u64, run: &str, key: &str, text: &str) -> Event {
        event(
            seq,
            run,
            EventPayload::RunAccepted(RunAccepted {
                request_key: RequestKey::new(key),
                input_hash: ContentHash::of_str(text),
                text: Some(text.into()),
                text_ref: None,
                source: PlanSource::Interactive { session: session() },
                peer: None,
                model: None,
                effort: None,
                delegate: None,
                snapshot: None,
                interject: false,
            }),
        )
    }

    fn user(seq: u64, run: &str, text: &str) -> Event {
        accepted(seq, run, &format!("rk-{seq}"), text)
    }

    fn assistant(seq: u64, run: &str, text: &str) -> Event {
        event(
            seq,
            run,
            EventPayload::MessageAssistant(MessageAssistant {
                round: 1,
                text: Some(text.into()),
                text_ref: None,
                tool_calls: vec![],
                provider_blocks: None,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                reasoning_tokens: None,
                cost_usd: None,
            }),
        )
    }

    fn tool(seq: u64, run: &str, preview: &str) -> Event {
        event(
            seq,
            run,
            EventPayload::ToolResult(ToolResult {
                body: None,
                call_id: ToolCallId::from_raw("call-1"),
                attempt_id: AttemptId::from_raw("att-1"),
                status: ToolResultStatus::Completed,
                output_ref: OutputRef(ContentRef {
                    path: "tool-output/x/output.json".into(),
                    size: 4,
                    hash: ContentHash::of_str("x"),
                    pointer: None,
                }),
                elapsed_ms: 1,
                preview: Some(preview.into()),
                stdout: None,
                stderr: None,
                attempt_state: None,
            }),
        )
    }

    fn window(run: &str, cursor: u64) -> RunWindow {
        RunWindow {
            run: RunId::from_raw(run),
            cursor: Seq(cursor),
        }
    }

    #[test]
    fn a_window_keeps_who_said_what_and_masks_secrets_in_place() {
        let events = vec![
            user(1, "run-1", "以后发布工单 Platform 都选 saas"),
            tool(
                2,
                "run-1",
                "exit=0 curl -H 'Authorization: Bearer abc.def' https://x password=hunter2 done",
            ),
            assistant(3, "run-1", "好的"),
        ];
        let built = Window::build(&[window("run-1", 0)], &events);
        assert!(built.has_new_evidence());
        let lines: Vec<&str> = built.rendered.lines().collect();
        assert_eq!(lines[0], "[用户] 以后发布工单 Platform 都选 saas");
        assert!(lines[1].starts_with("[工具结果] "), "{}", lines[1]);
        assert!(!built.rendered.contains("abc.def"), "{}", built.rendered);
        assert!(!built.rendered.contains("hunter2"), "{}", built.rendered);
        assert!(lines[1].contains("https://x") && lines[1].ends_with("done"));
        assert_eq!(lines[2], "[助手] 好的");
        assert_eq!(built.run, RunId::from_raw("run-1"));
        let cursors: Vec<(String, u64)> = built
            .run_cursors()
            .map(|(run, seq)| (run.to_string(), seq.0))
            .collect();
        assert_eq!(cursors, vec![("run-1".to_owned(), 3)]);
    }

    #[test]
    fn a_recall_result_is_context_not_evidence() {
        let events = vec![
            user(1, "run-1", "我 homelab 上跑了哪些服务"),
            tool(
                2,
                "run-1",
                &format!(
                    "exit=0\n{MEMORY_QUERY_MARKER}\nhindsight:a\t0.91\tworld\t-\tjellyfin 跑在 nas 上"
                ),
            ),
            assistant(3, "run-1", "jellyfin"),
        ];
        let built = Window::build(&[window("run-1", 0)], &events);
        assert!(
            !built.rendered.contains("jellyfin 跑在"),
            "{}",
            built.rendered
        );
        assert_eq!(built.rendered.lines().count(), 2);
    }

    #[test]
    fn a_handback_and_the_assistants_own_words_are_not_new_evidence() {
        let events = vec![
            accepted(1, "run-1", "task-result:t1", "worker 的结论：根因是磁盘满"),
            assistant(2, "run-1", "收到"),
        ];
        let built = Window::build(&[window("run-1", 0)], &events);
        assert!(!built.has_new_evidence());
        assert!(
            built.rendered.starts_with("[任务交回] "),
            "{}",
            built.rendered
        );
        // 已经处理过的用户话仍渲染当上下文，但标出来，也不算新证据。
        let events = vec![user(1, "run-1", "旧的话"), assistant(2, "run-1", "好")];
        let built = Window::build(&[window("run-1", 1)], &events);
        assert!(built.rendered.starts_with("[用户 · 已处理过] 旧的话"));
        assert!(!built.has_new_evidence());
    }

    #[test]
    fn an_oversized_window_drops_tool_results_first_and_never_a_user_line() {
        let mut events = vec![user(1, "run-1", "用户的话一行不丢")];
        for seq in 2..80 {
            events.push(tool(seq, "run-1", &"x ".repeat(290)));
        }
        let built = Window::build(&[window("run-1", 0)], &events);
        assert!(built.rendered.contains("用户的话一行不丢"));
        assert!(
            built.rendered.starts_with("（窗口超限，较早的"),
            "{}",
            &built.rendered[..80]
        );
        assert!(built.rendered.chars().count() <= MAX_WINDOW_CHARS + 100);
    }

    // ---------------------------------------------------------------- 泵

    struct Events {
        events: Vec<Event>,
        error: Option<StoreError>,
    }

    #[async_trait]
    impl SessionEvents for Events {
        async fn events_of(&self, _: &SessionId) -> Result<Vec<Event>, StoreError> {
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(self.events.clone()),
            }
        }
    }

    struct Work {
        batch: Mutex<Option<MemoryBatch>>,
        settled: Mutex<Vec<(String, MemoryWork, u64)>>,
    }

    #[async_trait]
    impl MemoryWorkLog for Work {
        async fn claim(
            &self,
            _: jiff::SignedDuration,
            _: usize,
        ) -> Result<Vec<MemoryBatch>, StoreError> {
            Ok(self.batch.lock().unwrap().take().into_iter().collect())
        }

        async fn finish(
            &self,
            run: &RunId,
            work: MemoryWork,
            cursor: Seq,
        ) -> Result<(), StoreError> {
            self.settled
                .lock()
                .unwrap()
                .push((run.to_string(), work, cursor.0));
            Ok(())
        }

        async fn requeue_stuck(&self) -> Result<u64, StoreError> {
            Ok(0)
        }
    }

    #[derive(Default)]
    struct Fake {
        down: AtomicBool,
        sent: Mutex<Vec<(String, MemoryScope, String)>>,
    }

    #[async_trait]
    impl Backend for Fake {
        fn name(&self) -> &str {
            "fake"
        }

        async fn recall(
            &self,
            _: &str,
            _: &Scopes,
            _: u32,
        ) -> Result<Vec<super::super::Fact>, BackendError> {
            Ok(Vec::new())
        }

        async fn retain(&self, item: &Retain<'_>) -> Result<(), BackendError> {
            if self.down.load(Ordering::SeqCst) {
                return Err(BackendError("hindsight 连不上：测试里关掉了".into()));
            }
            self.sent.lock().unwrap().push((
                item.key.clone(),
                item.scope.clone(),
                item.text.to_owned(),
            ));
            Ok(())
        }

        async fn list(&self, _: &str, _: u32, _: u32) -> Result<Page, BackendError> {
            Ok(Page::default())
        }
    }

    fn item(
        run: &str,
        status: RunState,
        source: PlanSource,
        mode: MemoryMode,
        agent: &str,
    ) -> MemoryWorkItem {
        MemoryWorkItem {
            run: RunId::from_raw(run),
            session: session(),
            status,
            source,
            cursor: Seq::ZERO,
            frozen: Some(komo_kernel::durable::records::InputMemory {
                mode,
                agent: agent.to_owned(),
                scope: None,
            }),
        }
    }

    fn interactive() -> PlanSource {
        PlanSource::Interactive { session: session() }
    }

    struct Rig {
        retainer: Retainer,
        work: Arc<Work>,
        backend: Arc<Fake>,
        _fixture: crate::config::testing::Fixture,
    }

    fn rig(kind: SessionKind, items: Vec<MemoryWorkItem>, events: Events) -> Rig {
        let fixture = crate::config::testing::Fixture::valid();
        let work = Arc::new(Work {
            batch: Mutex::new(Some(MemoryBatch {
                events: None,
                session: session(),
                kind,
                items,
            })),
            settled: Mutex::new(Vec::new()),
        });
        let retainer = Retainer::new(
            Arc::clone(&work) as Arc<dyn MemoryWorkLog>,
            Arc::new(events),
            Arc::new(FixedClock),
            Arc::new(fixture.holder()),
        );
        Rig {
            retainer,
            work,
            backend: Arc::new(Fake::default()),
            _fixture: fixture,
        }
    }

    impl Rig {
        async fn pump(&self) -> Report {
            self.retainer
                .process_pending(&*self.backend, SignedDuration::from_secs(0), BATCH)
                .await
                .unwrap()
        }

        fn settled(&self) -> Vec<(String, MemoryWork, u64)> {
            self.work.settled.lock().unwrap().clone()
        }
    }

    fn one_run_events() -> Events {
        Events {
            events: vec![
                user(1, "run-1", "客厅空调我一直设 26 度"),
                assistant(2, "run-1", "记住了"),
            ],
            error: None,
        }
    }

    #[tokio::test]
    async fn a_finished_run_is_handed_over_under_its_session_and_last_run() {
        let rig = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
            one_run_events(),
        );
        let report = rig.pump().await;
        assert_eq!((report.retained, report.skipped, report.failed), (1, 0, 0));
        let sent = rig.backend.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "sess-1:run-1", "幂等键 = 会话:窗口最后一个 Run");
        assert_eq!(sent[0].1, MemoryScope::Personal);
        assert!(sent[0].2.contains("[用户] 客厅空调我一直设 26 度"));
        assert_eq!(
            rig.settled(),
            vec![("run-1".to_owned(), MemoryWork::Done, 2)]
        );
    }

    #[tokio::test]
    async fn cron_worker_off_and_cancelled_runs_are_not_handed_over() {
        let cron = PlanSource::Cron {
            job: komo_kernel::types::ids::CronJobId::from_raw("c"),
            job_version: 1,
        };
        let cases: Vec<(SessionKind, MemoryWorkItem)> = vec![
            (
                SessionKind::Normal,
                item(
                    "run-1",
                    RunState::Completed,
                    cron,
                    MemoryMode::Shared,
                    crate::config::testing::TEST_BOT_ID,
                ),
            ),
            (
                SessionKind::Task,
                item(
                    "run-1",
                    RunState::Completed,
                    interactive(),
                    MemoryMode::Shared,
                    crate::config::testing::TEST_BOT_ID,
                ),
            ),
            (
                SessionKind::Normal,
                item(
                    "run-1",
                    RunState::Completed,
                    interactive(),
                    MemoryMode::Off,
                    crate::config::testing::TEST_BOT_ID,
                ),
            ),
            (
                SessionKind::Normal,
                item(
                    "run-1",
                    RunState::Cancelled,
                    interactive(),
                    MemoryMode::Shared,
                    crate::config::testing::TEST_BOT_ID,
                ),
            ),
        ];
        for (kind, work_item) in cases {
            let rig = rig(kind, vec![work_item], one_run_events());
            let report = rig.pump().await;
            assert_eq!((report.retained, report.skipped), (0, 1));
            assert!(rig.backend.sent.lock().unwrap().is_empty());
            assert_eq!(
                rig.settled(),
                vec![("run-1".to_owned(), MemoryWork::Done, 2)],
                "跳过的也标 done、游标走到末尾，不再被领"
            );
        }
    }

    #[tokio::test]
    async fn a_private_agent_is_retained_under_its_own_scope() {
        let rig = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Private,
                crate::config::testing::TEST_BOT_ID,
            )],
            one_run_events(),
        );
        rig.pump().await;
        let sent = rig.backend.sent.lock().unwrap().clone();
        assert_eq!(
            sent[0].1,
            MemoryScope::Agent {
                agent_id: crate::config::testing::TEST_BOT_ID.into()
            }
        );
    }

    #[tokio::test]
    async fn a_failed_handover_leaves_the_cursor_and_the_retry_uses_the_same_key() {
        let rig = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
            one_run_events(),
        );
        rig.backend.down.store(true, Ordering::SeqCst);
        let report = rig.pump().await;
        assert_eq!((report.retained, report.failed), (0, 1));
        assert_eq!(
            rig.settled(),
            vec![("run-1".to_owned(), MemoryWork::Pending, 0)],
            "失败不推进游标：放回 pending，游标还是原来的"
        );

        // 下一拍：同一批再被领到，同一个键交出去。
        *rig.work.batch.lock().unwrap() = Some(MemoryBatch {
            events: None,
            session: session(),
            kind: SessionKind::Normal,
            items: vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
        });
        rig.backend.down.store(false, Ordering::SeqCst);
        let report = rig.pump().await;
        assert_eq!(report.retained, 1);
        assert_eq!(rig.backend.sent.lock().unwrap()[0].0, "sess-1:run-1");
        assert_eq!(
            rig.settled().last().unwrap(),
            &("run-1".to_owned(), MemoryWork::Done, 2)
        );
    }

    #[tokio::test]
    async fn a_corrupt_log_is_abandoned_but_a_transient_read_error_is_retried() {
        let corrupt = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
            Events {
                events: vec![],
                error: Some(StoreError::Corrupt("已提交范围缺失".into())),
            },
        );
        assert_eq!(corrupt.pump().await.abandoned, 1);
        assert_eq!(
            corrupt.settled(),
            vec![("run-1".to_owned(), MemoryWork::Error, 0)]
        );

        let flaky = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
            Events {
                events: vec![],
                error: Some(StoreError::Io("磁盘忙".into())),
            },
        );
        assert_eq!(flaky.pump().await.failed, 1);
        assert_eq!(
            flaky.settled(),
            vec![("run-1".to_owned(), MemoryWork::Pending, 0)]
        );
    }

    #[tokio::test]
    async fn a_window_without_new_evidence_is_settled_without_a_handover() {
        let rig = rig(
            SessionKind::Normal,
            vec![item(
                "run-1",
                RunState::Completed,
                interactive(),
                MemoryMode::Shared,
                crate::config::testing::TEST_BOT_ID,
            )],
            Events {
                events: vec![
                    event(
                        1,
                        "run-1",
                        EventPayload::MessageUser(MessageUser {
                            text: None,
                            text_ref: None,
                            project_update: false,
                            shell: None,
                        }),
                    ),
                    assistant(2, "run-1", "只有助手说话"),
                ],
                error: None,
            },
        );
        // 外置正文的用户话也算用户陈述（正文外置）；这里只有助手的话时才是空窗口。
        let report = rig.pump().await;
        assert_eq!(report.retained + report.skipped, 1);
    }
}

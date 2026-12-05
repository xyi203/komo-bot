//! 模型自管上下文的纯逻辑（`docs/lean.md` §4.7）：`komo context show / drop / replace` 背后那几个
//! 纯函数，没有 I/O。
//!
//! 命令本身只**登记**一条编辑（会话级 document `komo.context_edits`，runtime 管）；下一圈 `prepare`
//! 把登记的编辑转成一条 [`CONTEXT_EDIT_ENTRY_KIND`] write entry——只带 `edits`（`Omit` /
//! `Replace`），与 checkpoint 同一次提交。entry 不可变：被删的 entry 照常留在存储里（trace 里原文
//! 还在），只是之后的上下文推导看不到它，模型自己也读不回来。
//!
//! 这里回答四件事：
//!
//! - [`list`]：当前上下文里有哪些可见条目（编号 = entry ID，`show` 给的就是它）；
//! - [`plan_edit`] / [`plan_batch`]：一条（或一批）登记的编辑合不合法、合法时转成 `edits`；
//! - 合法的含义：tool 调用与结果必须成对处理；不能动系统提示（不是条目，列不出来）、首条输入、
//!   最近 [`PROTECTED_RECENT_ROUNDS`] 轮；范围两端必须存在；
//! - [`unaccepted_edit`] / [`revert_edits`]：模型 API 拒收编辑后的请求时，退回编辑之前的样子。
//!
//! 没有用 `head`：编辑只是改某些条目的视图，系统基线与首条输入都不动；挪 `head` 会把基线和首条输入
//! 一并切掉，还会让系统段重写一遍基线。

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::compaction::{SUMMARY_PREFIX, estimate_messages_tokens};
use super::context::ContextView;
use super::ids::EntryId;
use super::message::{Content, ContentBlock, Message, StopReason};
use super::records::{ContextEdit, EditAction, EntryRecord};

/// 模型自管上下文落成的 write entry 的 `kind`：只带 `edits`；`data` 记采用了哪些登记、各省多少。
/// 退回（[`revert_edits`]）也是这个 kind，`data.revert` 指向被退回的那条。
pub const CONTEXT_EDIT_ENTRY_KIND: &str = "komo.context-edit";

/// 最近这么多轮（一轮 = 一条 assistant 回复加它的工具结果）不许动。
pub const PROTECTED_RECENT_ROUNDS: usize = 2;

/// `show` 里一行摘要最多这么多个字。
const SUMMARY_LINE_CHARS: usize = 60;

/// 条目的种类，`show` 的第二列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedKind {
    User,
    Assistant,
    ToolResult,
    /// 宿主附注（`[komo] …`、唤醒抬头、meter）。
    Note,
    /// 压缩摘要，或模型自己 `replace` 出来的摘要。
    Summary,
}

impl ListedKind {
    pub fn label(self) -> &'static str {
        match self {
            ListedKind::User => "user",
            ListedKind::Assistant => "assistant",
            ListedKind::ToolResult => "tool",
            ListedKind::Note => "note",
            ListedKind::Summary => "summary",
        }
    }
}

/// `show` 的一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedEntry {
    /// 编号 = entry ID：登记与采用之间不会因为前面删了东西而错位。
    pub id: u64,
    pub kind: ListedKind,
    pub tokens: u64,
    pub summary: String,
    /// 这一条不能动（首条输入、最近几轮）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub protected: bool,
}

/// `GET …/context` 的回答。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextListing {
    pub entries: Vec<ListedEntry>,
    pub total_tokens: u64,
}

/// 一次登记的编辑。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRequest {
    #[serde(flatten)]
    pub op: EditOp,
    /// 范围起点（含），`show` 里的编号。
    pub from: u64,
    /// 范围终点（含）。
    pub to: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum EditOp {
    /// 删掉范围里的条目。
    Drop,
    /// 用一段摘要替换范围里的条目。
    Replace { summary: String },
}

/// 为什么不能动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    FirstInput,
    RecentRounds,
}

/// 一条编辑不合法的原因；`Display` 就是给模型看的报错，写明为什么被拒、下一步怎么做。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    Reversed {
        from: u64,
        to: u64,
    },
    NotFound {
        id: u64,
    },
    Protected {
        id: u64,
        why: Protection,
    },
    /// `inside` 在范围里，和它配对的 `outside`（工具调用 ↔ 结果）不在。
    SplitPair {
        inside: u64,
        outside: u64,
    },
    EmptySummary,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Reversed { from, to } => {
                write!(f, "范围 #{from}-#{to} 的起点比终点大：写成 小编号-大编号。")
            }
            EditError::NotFound { id } => write!(
                f,
                "#{id} 不在你现在的上下文里（编号来自 komo context show；已经删过、压缩掉的，\
                 和系统提示都不是可编辑的条目）。先 komo context show 看现有的编号。"
            ),
            EditError::Protected {
                id,
                why: Protection::FirstInput,
            } => write!(
                f,
                "#{id} 是首条输入（或压缩后的摘要），不能动。范围从它后面的条目起。"
            ),
            EditError::Protected {
                id,
                why: Protection::RecentRounds,
            } => write!(
                f,
                "#{id} 在最近 {PROTECTED_RECENT_ROUNDS} 轮里，不能动：模型还要接着用它们。\
                 范围缩到更早的条目，或等这几轮过去再精简。"
            ),
            EditError::SplitPair { inside, outside } => write!(
                f,
                "#{inside} 在范围里，但和它配对的 #{outside} 不在：工具调用和它的结果必须一起处理。\
                 把范围改成包含 #{outside}，或缩到不含 #{inside}。"
            ),
            EditError::EmptySummary => write!(
                f,
                "replace 需要摘要正文：从 stdin 传入（写清被替换的内容里之后还要用的事实）。"
            ),
        }
    }
}

impl std::error::Error for EditError {}

/// 一条合法编辑转出来的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedEdit {
    pub edits: Vec<ContextEdit>,
    /// 被动到的条目，按次序。
    pub entries: Vec<EntryId>,
    /// 估计省下多少 token（替换时已扣掉摘要自己）。
    pub saved_tokens: u64,
}

/// 一批登记的编辑按次序采用的结果：后一条看得到前一条已经改过的上下文。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BatchPlan {
    /// 采用了的：登记号与它转出来的编辑。
    pub applied: Vec<(u64, PlannedEdit)>,
    /// 没采用的：登记号与原因。
    pub rejected: Vec<(u64, EditError)>,
}

impl BatchPlan {
    /// 全部采用的编辑，按登记次序（同一目标后者覆盖前者）。
    pub fn edits(&self) -> Vec<ContextEdit> {
        self.applied
            .iter()
            .flat_map(|(_, planned)| planned.edits.iter().cloned())
            .collect()
    }

    pub fn saved_tokens(&self) -> u64 {
        self.applied
            .iter()
            .map(|(_, planned)| planned.saved_tokens)
            .sum()
    }
}

/// 上下文里一个可编辑条目的当前样子（edits 之后的贡献）。
#[derive(Debug, Clone)]
struct Row {
    id: EntryId,
    messages: Vec<Message>,
}

fn rows_of(view: &ContextView) -> Vec<Row> {
    view.entries
        .iter()
        .zip(&view.contributions)
        .filter(|(_, messages)| messages.iter().any(|message| !message.is_system()))
        .map(|(id, messages)| Row {
            id: *id,
            messages: messages
                .iter()
                .filter(|message| !message.is_system())
                .cloned()
                .collect(),
        })
        .collect()
}

fn leading(row: &Row) -> &Message {
    &row.messages[0]
}

fn kind_of(row: &Row) -> ListedKind {
    match leading(row) {
        Message::Assistant(_) => ListedKind::Assistant,
        Message::ToolResult(_) => ListedKind::ToolResult,
        Message::User(user) => {
            let text = content_text(&user.content);
            if text.starts_with(SUMMARY_PREFIX.lines().next().unwrap_or_default())
                || text.starts_with(REPLACEMENT_HEAD)
            {
                ListedKind::Summary
            } else if user.host_origin().is_some() {
                ListedKind::Note
            } else {
                ListedKind::User
            }
        }
        Message::System(_) => unreachable!("system 消息已经滤掉"),
    }
}

/// 模型自己 `replace` 出来的摘要的开头；`show` 靠它认出摘要。
const REPLACEMENT_HEAD: &str = "[你的摘要";

fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.clone(),
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    clip(line, SUMMARY_LINE_CHARS)
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

/// 一次调用的一句话说明：`description` 优先，没有就取参数里第一个字符串。
fn describe_call(arguments: &Value) -> String {
    let text = arguments
        .get("description")
        .and_then(Value::as_str)
        .or_else(|| {
            arguments
                .as_object()
                .and_then(|map| map.values().find_map(Value::as_str))
        })
        .unwrap_or_default();
    first_line(text)
}

fn summary_of(row: &Row, calls: &HashMap<&str, (&str, &Value)>) -> String {
    match leading(row) {
        Message::User(user) => first_line(&content_text(&user.content)),
        Message::Assistant(assistant) => {
            let called: Vec<String> = assistant
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::ToolCall {
                        name, arguments, ..
                    } => Some(
                        format!("{name} {}", describe_call(arguments))
                            .trim()
                            .to_owned(),
                    ),
                    _ => None,
                })
                .collect();
            if called.is_empty() {
                first_line(
                    &assistant
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            } else {
                clip(&format!("调用 {}", called.join("；")), SUMMARY_LINE_CHARS)
            }
        }
        Message::ToolResult(result) => {
            let what = calls
                .get(result.tool_call_id.as_str())
                .map(|(_, arguments)| describe_call(arguments))
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| {
                    first_line(
                        &result
                            .content
                            .iter()
                            .filter_map(|block| match block {
                                ContentBlock::Text { text, .. } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                });
            clip(&format!("{} {what}", result.tool_name), SUMMARY_LINE_CHARS)
        }
        Message::System(_) => String::new(),
    }
}

/// 首条输入与最近几轮：哪些行不能动。
fn protected_rows(rows: &[Row]) -> Vec<Option<Protection>> {
    let assistants: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            row.messages
                .iter()
                .any(|message| matches!(message, Message::Assistant(_)))
        })
        .map(|(index, _)| index)
        .collect();
    // 不足两轮：整个上下文都算"最近"。
    let tail_from = if assistants.len() > PROTECTED_RECENT_ROUNDS - 1 {
        assistants[assistants.len() - PROTECTED_RECENT_ROUNDS]
    } else {
        0
    };
    rows.iter()
        .enumerate()
        .map(|(index, _)| {
            if index == 0 {
                Some(Protection::FirstInput)
            } else if index >= tail_from {
                Some(Protection::RecentRounds)
            } else {
                None
            }
        })
        .collect()
}

fn listing_of(rows: &[Row]) -> Vec<ListedEntry> {
    let calls = call_index(rows);
    let protected = protected_rows(rows);
    rows.iter()
        .zip(protected)
        .map(|(row, protection)| ListedEntry {
            id: row.id.get(),
            kind: kind_of(row),
            tokens: estimate_messages_tokens(&row.messages),
            summary: summary_of(row, &calls),
            protected: protection.is_some(),
        })
        .collect()
}

/// 当前上下文里的可见条目（系统提示、没有贡献的 entry 不在里面）。
pub fn list(view: &ContextView) -> ContextListing {
    let entries = listing_of(&rows_of(view));
    ContextListing {
        total_tokens: estimate_messages_tokens(&view.messages),
        entries,
    }
}

/// `show` 的文本：每行 `#编号 类型 token 摘要`，受保护的行尾标 `（受保护）`；`from` 给了就从那个编号起。
pub fn render_listing(listing: &ContextListing, from: Option<u64>) -> String {
    let mut out: Vec<String> = listing
        .entries
        .iter()
        .filter(|entry| from.is_none_or(|from| entry.id >= from))
        .map(|entry| {
            format!(
                "#{} {} {} {}{}",
                entry.id,
                entry.kind.label(),
                entry.tokens,
                entry.summary,
                if entry.protected {
                    "（受保护）"
                } else {
                    ""
                }
            )
        })
        .collect();
    out.push(format!("合计约 {} token", listing.total_tokens));
    out.join("\n")
}

/// 调用 id → (工具名, 参数)。
fn call_index(rows: &[Row]) -> HashMap<&str, (&str, &Value)> {
    let mut calls = HashMap::new();
    for row in rows {
        for message in &row.messages {
            if let Message::Assistant(assistant) = message {
                for block in &assistant.content {
                    if let ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                        ..
                    } = block
                    {
                        calls.insert(id.as_str(), (name.as_str(), arguments));
                    }
                }
            }
        }
    }
    calls
}

/// 摘要替换消息：普通 user 消息（不标宿主来源——之后压缩时它得被当成内容收进摘要，而不是被跳过）。
fn replacement_message(from: u64, to: u64, summary: &str, now: i64) -> Message {
    Message::user(
        format!(
            "{REPLACEMENT_HEAD} · 替换 #{from}-#{to}]\n{}",
            summary.trim()
        ),
        now,
    )
}

/// 校验并转换一条编辑；合法时把 `rows` 改成编辑之后的样子。
fn plan_on(rows: &mut Vec<Row>, request: &EditRequest, now: i64) -> Result<PlannedEdit, EditError> {
    if request.from > request.to {
        return Err(EditError::Reversed {
            from: request.from,
            to: request.to,
        });
    }
    if let EditOp::Replace { summary } = &request.op
        && summary.trim().is_empty()
    {
        return Err(EditError::EmptySummary);
    }
    for end in [request.from, request.to] {
        if !rows.iter().any(|row| row.id.get() == end) {
            return Err(EditError::NotFound { id: end });
        }
    }
    let protection = protected_rows(rows);
    let selected: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| (request.from..=request.to).contains(&row.id.get()))
        .map(|(index, _)| index)
        .collect();
    if let Some(&index) = selected.iter().find(|&&index| protection[index].is_some()) {
        return Err(EditError::Protected {
            id: rows[index].id.get(),
            why: protection[index].expect("filtered above"),
        });
    }

    let chosen: HashSet<EntryId> = selected.iter().map(|&index| rows[index].id).collect();
    let mut call_row: HashMap<&str, EntryId> = HashMap::new();
    let mut result_row: HashMap<&str, EntryId> = HashMap::new();
    for row in rows.iter() {
        for message in &row.messages {
            match message {
                Message::Assistant(assistant) => {
                    for (id, _) in assistant.tool_calls() {
                        call_row.insert(id, row.id);
                    }
                }
                Message::ToolResult(result) => {
                    result_row.insert(result.tool_call_id.as_str(), row.id);
                }
                _ => {}
            }
        }
    }
    for (call, call_entry) in &call_row {
        if let Some(result_entry) = result_row.get(call) {
            match (chosen.contains(call_entry), chosen.contains(result_entry)) {
                (true, false) => {
                    return Err(EditError::SplitPair {
                        inside: call_entry.get(),
                        outside: result_entry.get(),
                    });
                }
                (false, true) => {
                    return Err(EditError::SplitPair {
                        inside: result_entry.get(),
                        outside: call_entry.get(),
                    });
                }
                _ => {}
            }
        }
    }

    let removed_tokens: u64 = selected
        .iter()
        .map(|&index| estimate_messages_tokens(&rows[index].messages))
        .sum();
    let ids: Vec<EntryId> = selected.iter().map(|&index| rows[index].id).collect();
    let (edits, kept_tokens) = match &request.op {
        EditOp::Drop => (ids.iter().map(|id| ContextEdit::omit(*id)).collect(), 0),
        EditOp::Replace { summary } => {
            let message = replacement_message(request.from, request.to, summary, now);
            let tokens = estimate_messages_tokens(std::slice::from_ref(&message));
            let mut edits = vec![ContextEdit::replace(ids[0], vec![message])];
            edits.extend(ids[1..].iter().map(|id| ContextEdit::omit(*id)));
            (edits, tokens)
        }
    };
    // 把 rows 推进到编辑之后：第一条换成摘要（或一起删掉），其余删掉。
    for edit in &edits {
        match &edit.action {
            EditAction::Omit => rows.retain(|row| row.id != edit.target),
            EditAction::Replace { messages } => {
                if let Some(row) = rows.iter_mut().find(|row| row.id == edit.target) {
                    row.messages = messages.clone();
                }
            }
        }
    }
    Ok(PlannedEdit {
        edits,
        entries: ids,
        saved_tokens: removed_tokens.saturating_sub(kept_tokens),
    })
}

/// 一条编辑对当前上下文合不合法，合法时转成 `edits`（命令登记时先过一遍，好当场报错）。
pub fn plan_edit(
    view: &ContextView,
    request: &EditRequest,
    now: i64,
) -> Result<PlannedEdit, EditError> {
    plan_on(&mut rows_of(view), request, now)
}

/// 一批登记的编辑按次序采用：后一条看得到前一条改过的上下文；不合法的只记原因，不拦别的。
pub fn plan_batch(view: &ContextView, requests: &[(u64, EditRequest)], now: i64) -> BatchPlan {
    let mut rows = rows_of(view);
    let mut plan = BatchPlan::default();
    for (id, request) in requests {
        match plan_on(&mut rows, request, now) {
            Ok(planned) => plan.applied.push((*id, planned)),
            Err(error) => plan.rejected.push((*id, error)),
        }
    }
    plan
}

/// 最近一次采用、之后还没有任何一条回复被模型 API 接受过的编辑 entry：下一次请求若被拒收，
/// 退回的就是它。退回本身（`data.revert`）之后不再退——否则拒收一直拒收会转圈。
///
/// `entries` 是这个上下文可见的 entry，按 ID 升序。
pub fn unaccepted_edit(entries: &[EntryRecord]) -> Option<&EntryRecord> {
    for entry in entries.iter().rev() {
        if entry.kind == CONTEXT_EDIT_ENTRY_KIND {
            let reverted = entry
                .data
                .as_ref()
                .is_some_and(|data| data.get("revert").is_some());
            return (!reverted).then_some(entry);
        }
        let accepted = entry.model.iter().flatten().any(|message| {
            matches!(
                message,
                Message::Assistant(assistant)
                    if !assistant.stop_reason.excluded_from_context()
                        && assistant.stop_reason != StopReason::Deferred
            )
        });
        if accepted {
            return None;
        }
    }
    None
}

/// 退回 `bad` 的编辑：每个目标恢复到 `bad` 之前的视图——更早的 edit（衰减、更早的自管编辑）
/// 还在就恢复成它，没有就恢复成条目原来的消息。`entries` 是可见 entry，按 ID 升序。
pub fn revert_edits(entries: &[EntryRecord], bad: &EntryRecord) -> Vec<ContextEdit> {
    bad.edits
        .iter()
        .map(|edit| {
            let earlier = entries
                .iter()
                .take_while(|entry| entry.id < bad.id)
                .flat_map(|entry| entry.edits.iter())
                .filter(|earlier| earlier.target == edit.target)
                .last();
            match earlier {
                Some(earlier) => earlier.clone(),
                None => {
                    let original = entries
                        .iter()
                        .find(|entry| entry.id == edit.target)
                        .and_then(|entry| entry.model.clone())
                        .unwrap_or_default();
                    ContextEdit::replace(edit.target, original)
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;

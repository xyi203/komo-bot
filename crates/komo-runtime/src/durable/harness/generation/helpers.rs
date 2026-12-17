//! 各阶段共用的小函数：重复调用的判定、消息文字、工具分组、预算与用量记账。

use super::*;

pub(super) fn has_image(message: &Message) -> bool {
    let blocks = match message {
        Message::User(user) => match &user.content {
            Content::Blocks(blocks) => blocks,
            _ => return false,
        },
        Message::ToolResult(result) => &result.content,
        _ => return false,
    };
    blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }))
}

/// 这条最终回答有字（只有思考或空回复不算"说了话"）。
pub(super) fn answer_said(message: &AssistantMessage) -> bool {
    message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { text, .. } if !text.trim().is_empty()))
}

pub(super) fn same_args(tool: &str, a: &Value, b: &Value) -> bool {
    if tool != "codemode" {
        return a == b;
    }
    // 没写 timeout_s 的按「没写」比，不拿 home 会话的 120 秒去补：worker 的默认值是 600 秒，
    // 补成 120 会把「没写」和「显式 120」当成同一次调用。
    let timeout = |args: &Value| args.get("timeout_s").and_then(Value::as_u64);
    a.get("code") == b.get("code") && timeout(a) == timeout(b)
}

pub(super) fn same_result(a: &ToolResultMessage, b: &ToolResultMessage) -> bool {
    if a.is_error != b.is_error {
        return false;
    }
    match (
        a.details.as_ref().and_then(|d| d.get("progress")),
        b.details.as_ref().and_then(|d| d.get("progress")),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => a.content == b.content,
    }
}

/// 只比较同一段中的连续调用。旧结果没有稳定摘要时，用可见内容比较。
pub(super) fn identical_streak(messages: &[Message]) -> Option<(usize, String, bool)> {
    let mut first: Option<(&str, &Value, Option<&ToolResultMessage>)> = None;
    let mut count = 0;
    let mut results = std::collections::HashMap::new();
    let mut repeated_error = false;
    'history: for message in messages.iter().rev() {
        let assistant = match message {
            Message::ToolResult(result) => {
                results.insert(result.tool_call_id.as_str(), result);
                continue;
            }
            Message::System(_) => continue,
            Message::User(user)
                if user.host_origin() == Some("host") && !is_nudge_note(&user.content) =>
            {
                continue;
            }
            Message::Assistant(assistant) => assistant,
            _ => break,
        };
        let mut called = false;
        for block in assistant.content.iter().rev() {
            let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
            else {
                continue;
            };
            called = true;
            let result = results.remove(id.as_str());
            let (tool, previous, prior) = *first.get_or_insert((name, arguments, result));
            if tool != name {
                break 'history;
            }
            let mut failed = false;
            if name == "codemode"
                && let (Some(a), Some(b)) = (result, prior)
            {
                if !same_result(a, b) {
                    break 'history;
                }
                failed = a.is_error
                    || a.details
                        .as_ref()
                        .is_some_and(|d| d["nestedFailed"] == true);
            }
            if !same_args(name, previous, arguments) {
                if !failed {
                    break 'history;
                }
                repeated_error = true;
            }
            count += 1;
        }
        if !called {
            break;
        }
    }
    first.map(|(name, _, _)| (count, name.to_owned(), repeated_error))
}

pub(super) fn nudge_text(count: usize, tool: &str, repeated_error: bool) -> String {
    let reason = if repeated_error {
        format!("调用 `{tool}` 遇到相同错误")
    } else {
        format!("用完全相同的参数调用 `{tool}`")
    };
    format!(
        "[komo] 你已经连续 {count} 次{reason}。请核对结果是否有变化。若在等条件满足，可用 komo automation create --every 5m --precheck '<命令>' --once 登记条件等待；否则换个办法，或者说明卡在哪里、需要什么。"
    )
}

pub(super) fn is_nudge_note(content: &Content) -> bool {
    match content {
        Content::Text(text) => text.contains("用完全相同的参数调用") || text.contains("遇到相同错误"),
        Content::Blocks(blocks) => blocks.iter().any(|block| {
            matches!(block, ContentBlock::Text { text, .. } if text.contains("用完全相同的参数调用") || text.contains("遇到相同错误"))
        }),
    }
}

/// 一条 assistant 消息的正文（文字块直接相连：续写是从断开处接着写的）。
pub(super) fn message_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// 一条 assistant entry 的正文（[`message_text`]）；不是 assistant entry 就是空的。
pub(super) fn entry_text(entry: &EntryRecord) -> String {
    entry
        .model
        .iter()
        .flatten()
        .find_map(|message| match message {
            Message::Assistant(message) => Some(message_text(message)),
            _ => None,
        })
        .unwrap_or_default()
}

/// conversation 所在的 Session 行（还没有行的测试 conversation 是 `None`）。
pub(super) async fn session_of(
    tx: &mut crate::durable::tx::Tx,
    conversation: ConversationId,
) -> Result<Option<komo_kernel::durable::SessionRecord>, DurableError> {
    let Some(session) = tx
        .conversation(conversation)
        .await?
        .and_then(|record| record.session)
    else {
        return Ok(None);
    };
    tx.session(&session).await
}

pub(super) fn entries_tool_calls(message: &AssistantMessage) -> Vec<(String, String)> {
    message
        .tool_calls()
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

/// `pending` 里的调用（id 与名字），按调用顺序。
pub(super) fn pending_of(
    message: Option<&AssistantMessage>,
    pending: &[String],
) -> Vec<(String, String)> {
    let calls = message.map(entries_tool_calls).unwrap_or_default();
    pending
        .iter()
        .filter_map(|id| calls.iter().find(|(call, _)| call == id).cloned())
        .collect()
}

/// 一组只读调用最多同时在飞几个；再多的排进下一组（模型一轮发几十个 `read` / `rg` 时
/// 不一下子全压上去）。
pub(super) const MAX_PARALLEL_CALLS: usize = 10;

/// 下一组有几个调用：第一个是只读的，就连同后面连续的只读调用一起（同时在飞，至多
/// [`MAX_PARALLEL_CALLS`] 个）；否则它自成一组。只读与否看工具名与这个调用的参数（`komo`
/// 一个工具里既有读也有写）。
pub(super) fn group_len(
    tools: &ToolSet,
    calls: &[(String, String)],
    message: Option<&AssistantMessage>,
) -> usize {
    let parallel = |(id, name): &(String, String)| {
        let args = message
            .and_then(|message| {
                message.content.iter().find_map(|block| match block {
                    ContentBlock::ToolCall {
                        id: call,
                        arguments,
                        ..
                    } if call == id => Some(arguments),
                    _ => None,
                })
            })
            .unwrap_or(&serde_json::Value::Null);
        tools.parallel_safe(name, args)
    };
    let Some(first) = calls.first() else {
        return 0;
    };
    if !parallel(first) {
        return 1;
    }
    calls
        .iter()
        .take_while(|call| parallel(call))
        .take(MAX_PARALLEL_CALLS)
        .count()
}

/// 建一组工具任务，由生成任务拥有；返回任务 ID，按调用顺序。
pub(super) async fn create_group(
    tx: &mut crate::durable::tx::Tx,
    generation: &GenerationTask,
    owner: TaskId,
    assistant: EntryId,
    group: &[(String, String)],
) -> Result<Vec<TaskId>, DurableError> {
    let mut ids = Vec::with_capacity(group.len());
    for (call_id, _) in group {
        let id = tx
            .create_task(
                &generation.tool,
                json!({ "kind": "model", "assistant": assistant, "callId": call_id }),
                Ownership::Task(owner),
                TaskOptions::default(),
            )
            .await?;
        ids.push(id);
    }
    Ok(ids)
}

/// 失败的请求记成一条 assistant entry：没有内容，`stopReason: error`，错误文字在 `errorMessage`。
pub(super) fn error_message(model: &ModelConfig, text: &str, now: i64) -> AssistantMessage {
    let mut extra = Map::new();
    extra.insert("provider".into(), json!(model.provider));
    extra.insert("model".into(), json!(model.model));
    extra.insert("errorMessage".into(), json!(text));
    AssistantMessage {
        content: Vec::<ContentBlock>::new(),
        stop_reason: StopReason::Error,
        timestamp: now,
        extra,
    }
}

/// 节流提交部分回复（§3.6）：每 `interval` 最多一次、同一时刻一次在飞，只写 `komo.live` 的
/// 一个字段，所以经 `Line` 走 `commit_progress`。`stop` 之后返回；在飞的那次先完成。
pub(super) async fn commit_partials(
    rt: TaskRuntime,
    latest: Arc<Mutex<Option<AssistantMessage>>>,
    stop: CancellationToken,
    interval: std::time::Duration,
    attempt: u32,
) {
    let conversation = rt.conversation();
    let mut written: Option<Value> = None;
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        let Some(partial) = latest.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            continue;
        };
        let Ok(value) = serde_json::to_value(&partial) else {
            continue;
        };
        if written.as_ref() == Some(&value) {
            continue;
        }
        let stored = value.clone();
        let committed = rt
            .commit(move |tx, _| {
                Box::pin(async move {
                    tx.mark_progress();
                    let mut live = live::load(tx, conversation).await?;
                    let generation = live.generation.get_or_insert(GenerationLive {
                        attempt,
                        message: None,
                        retry: None,
                    });
                    generation.message = Some(stored);
                    live::store(tx, conversation, &live).await?;
                    Ok(None)
                })
            })
            .await;
        match committed {
            Ok(()) => written = Some(value),
            // abort 标记或关闭之后的拒绝是预期的；已提交状态保持一致。
            Err(_) if rt.cancelled().is_cancelled() => return,
            Err(error) => {
                let _ = rt.report(&format!("committing a partial reply failed: {error}"));
            }
        }
    }
}

/// 给 `HarnessHooks` 用：生成任务被调度器写成 faulted / orphaned 时的清理。
pub(in crate::durable::harness) async fn settle_scheduler_outcome(
    tx: &mut crate::durable::tx::Tx,
    this: &GenerationTask,
    conversation: ConversationId,
    task: TaskId,
    settlement: &SubmissionSettlement,
) -> Result<(), DurableError> {
    // 这笔提交已经写过任务记录，但 head 标记只来自 entry、这里在 `convert_partial` 之前读，
    // `Tx::latest_head_marker` 认这种读。
    let successor = inbox::prepare_boundary(tx, conversation, this.modes()).await?;
    let mut live = live::load(tx, conversation).await?;
    if live.run.as_ref().is_none_or(|run| run.task != task) {
        return Ok(());
    }
    live::convert_partial(tx, conversation, &mut live).await?;
    report::end_run_abnormal(
        tx,
        this,
        conversation,
        &mut live,
        task,
        settlement,
        successor,
    )
    .await?;
    live::store(tx, conversation, &live).await
}

/// 已知的用量之和。**未知不是零**（§8.5）：`None` 贡献 0 只是因为它压根没进预算比较。
/// `reasoning` 已经算在 `output` 里，不再另加。
pub(super) fn spent(usage: &komo_kernel::types::model::TokenUsage) -> u64 {
    usage.input.unwrap_or(0) + usage.output.unwrap_or(0)
}

pub(super) struct BudgetCheck {
    pub(super) check_rounds: bool,
    pub(super) max_rounds: Option<u32>,
    pub(super) max_tokens: Option<u64>,
}

pub(super) fn over_budget(run: &live::RunControl, check: &BudgetCheck) -> Option<String> {
    if check.check_rounds
        && let Some(max) = check.max_rounds
        && run.rounds >= max
    {
        return Some(format!("超过总轮数预算（{max}）"));
    }
    if let Some(limit) = check.max_tokens
        && run.tokens > limit
    {
        return Some(format!("超过 token 预算（{limit}）"));
    }
    None
}

pub(super) fn record_turn_usage(
    run: &mut live::RunControl,
    bump_round: bool,
    usage: &TokenUsage,
    turn_cost: Option<f64>,
) {
    if bump_round {
        run.rounds += 1;
    }
    run.tokens += spent(usage);
    run.usage.add(usage);
    if let Some(cost_usd) = turn_cost {
        run.cost_usd = Some(run.cost_usd.unwrap_or(0.0) + cost_usd);
    }
}

pub(super) async fn append_assistant_with_cost(
    tx: &mut crate::durable::tx::Tx,
    conversation: ConversationId,
    message: AssistantMessage,
    cost_usd: Option<f64>,
) -> Result<EntryRecord, DurableError> {
    match cost_usd {
        Some(cost_usd) => {
            append_assistant_with_data(tx, conversation, message, json!({ "costUsd": cost_usd }))
                .await
        }
        None => append_assistant(tx, conversation, message).await,
    }
}

/// 重复调用的判定：没写 `timeout_s` 与显式写了 120 不是同一次调用（worker 默认 600 秒）。
#[cfg(test)]
mod same_args_tests {
    use super::same_args;
    use serde_json::json;

    #[test]
    fn an_unwritten_timeout_is_not_the_same_as_an_explicit_120() {
        let bare = json!({ "code": "x" });
        let explicit = json!({ "code": "x", "timeout_s": 120 });
        assert!(!same_args("codemode", &bare, &explicit));
        assert!(same_args(
            "codemode",
            &bare,
            &json!({ "code": "x", "description": "别的" })
        ));
        assert!(same_args(
            "codemode",
            &explicit,
            &json!({ "code": "x", "timeout_s": 120 })
        ));
    }
}

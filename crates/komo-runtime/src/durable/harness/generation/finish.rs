//! 一轮的收尾：失败收场、最终回答、开工具轮、等工具、交给下一个 generation。

use super::*;

impl GenerationTask {
    /// 追加失败的 assistant entry，输入以 `model_error` 收场，任务失败。
    pub(super) async fn fail_with_message(
        &self,
        rt: &TaskRuntime,
        message: AssistantMessage,
        text: String,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                report::end_run_abnormal(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &unanswered("model_error", Some(&text)),
                    successor,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(failed(text, "model_error", None)))
            })
        })
        .await?;
        Ok(())
    }

    /// 没有模型 / 预算之类在请求之前就定下来的失败：输入 `unanswered`，任务失败。
    pub(super) async fn fail_run(
        &self,
        rt: &TaskRuntime,
        reason: &'static str,
        message: String,
        detail: Option<String>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                live::convert_partial(tx, conversation, &mut live).await?;
                let text = detail.unwrap_or_else(|| message.clone());
                report::end_run_abnormal(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &unanswered(reason, Some(&text)),
                    successor,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(failed(message, reason, None)))
            })
        })
        .await?;
        Ok(())
    }

    /// 最终回答：final boundary 放收件箱里排着的项；输入 `done`，选中的用户项开后继 run。
    pub(super) async fn answer(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let modes = self.modes();
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let now = tx.now();
                // 会话行在这一次提交里记下"最后一句话"的时刻（对话列表按它排序）；Session 行不算表写，
                // 读它不受"表读先于表写"的限制，但 conversation 行要在第一次表写之前读。
                let said = answer_said(&message);
                let session = match said {
                    true => session_of(tx, conversation).await?,
                    false => None,
                };
                // 续写收尾：前面被截断的几段（表读，先于第一次表写）接上这一段，整段正文记进回答
                // entry 的 `data.text`——渠道投递、任务交回只读回答这一条 entry。
                let continued = live
                    .run
                    .as_ref()
                    .filter(|run| run.task == task.id())
                    .map(|run| run.continued.clone())
                    .unwrap_or_default();
                let mut whole = String::new();
                for id in &continued {
                    if let Some(part) = tx.entry(*id).await? {
                        whole.push_str(&entry_text(&part));
                    }
                }
                let entry = if continued.is_empty() {
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?
                } else {
                    whole.push_str(&message_text(&message));
                    let mut data = json!({ "continued": continued, "text": whole });
                    if let Some(cost_usd) = turn_cost {
                        data["costUsd"] = json!(cost_usd);
                    }
                    entries::append_assistant_with_data(tx, conversation, message, data).await?
                };
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    record_turn_usage(run, false, &usage, turn_cost);
                }
                if let Some(mut record) = session {
                    record.last_message_at = now;
                    tx.put_session(record);
                }
                let result = inbox::apply_boundary(tx, &mut boundary, At::Final, now).await?;
                let idle = result.users.is_empty() && boundary.inbox.items.is_empty();
                report::end_answered_run(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    entry.id,
                    idle,
                )
                .await?;
                if !result.users.is_empty() {
                    inbox::start_run(tx, &this, conversation, &mut live, result.users).await?;
                }
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// 追加发起调用的 assistant entry，同一次提交里建第一组工具任务并 `waiting`。
    pub(super) async fn start_tool_round(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        calls: Vec<(String, String)>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let size = if calls.len() == 1 {
            1
        } else {
            let tools = self
                .deps
                .hooks
                .tools(conversation)
                .await
                .map_err(|e| TaskError::new(e.to_string()))?;
            group_len(&tools, &calls, Some(&message))
        };
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let limits = request.limits.clone();
        let has_budget = limits.max_tokens.is_some();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 预算超了要以非正常收尾放排队的输入：表读先于第一次表写，所以有预算才先备好。
                let successor = if has_budget {
                    Some(inbox::prepare_boundary(tx, conversation, modes).await?)
                } else {
                    None
                };
                let mut live = live::load(tx, conversation).await?;
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                // 预算：先记这一轮，再看 token 有没有超（回复已落账，调用不执行）。
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations = 0;
                    run.continued.clear();
                    record_turn_usage(run, true, &usage, turn_cost);
                    if let Some(text) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: false,
                            max_rounds: None,
                            max_tokens: limits.max_tokens,
                        },
                    ) {
                        report::end_run_abnormal(
                            tx,
                            &this,
                            conversation,
                            &mut live,
                            task.id(),
                            &unanswered("budget", Some(&text)),
                            successor.expect("有预算时备过"),
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                let (group, rest) = calls.split_at(size);
                let ids = create_group(tx, &this, task.id(), entry.id, group).await?;
                let mut slots: Vec<ToolSlot> = Vec::with_capacity(calls.len());
                for (index, (call_id, name)) in calls.iter().enumerate() {
                    let mut slot = ToolSlot::pending(call_id, name);
                    slot.task_id = ids.get(index).copied();
                    slots.push(slot);
                }
                live.generation = None;
                live.tools = Some(slots);
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Tools {
                    assistant: entry.id,
                    tools: ids.clone(),
                    pending: rest.iter().map(|(id, _)| id.clone()).collect(),
                };
                Ok(Some(waiting(encode(&checkpoint), ids)))
            })
        })
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------ tools

    pub(super) async fn tools_phase(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
        tools: Vec<TaskId>,
        pending: Vec<String>,
    ) -> Result<(), TaskError> {
        if pending.is_empty() {
            return self.finish_round(rt, assistant).await;
        }
        // 顺序组：建下一组调用的工具任务，再等它们。
        let conversation = rt.conversation();
        let message = self.assistant_message(rt, assistant).await?;
        let calls = pending_of(message.as_ref(), &pending);
        let set = match self.deps.hooks.tools(conversation).await {
            Ok(set) => set,
            Err(HookError::NoModel(message)) | Err(HookError::Failed(message)) => {
                return Err(TaskError::new(message));
            }
        };
        let size = group_len(&set, &calls, message.as_ref());
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                let (group, rest) = calls.split_at(size);
                let ids = create_group(tx, &this, task.id(), assistant, group).await?;
                for ((call_id, _), id) in group.iter().zip(&ids) {
                    if let Some(slot) = live
                        .tools
                        .iter_mut()
                        .flatten()
                        .find(|slot| &slot.call_id == call_id && slot.task_id.is_none())
                    {
                        slot.task_id = Some(*id);
                    }
                }
                live::store(tx, conversation, &live).await?;
                let mut all = tools;
                all.extend(&ids);
                let checkpoint = Checkpoint::Tools {
                    assistant,
                    tools: all,
                    pending: rest.iter().map(|(id, _)| id.clone()).collect(),
                };
                Ok(Some(waiting(encode(&checkpoint), ids)))
            })
        })
        .await?;
        Ok(())
    }

    /// `pending` 里的调用（id 与名字），按调用顺序，从发起它们的 assistant entry 读。
    pub(super) async fn pending_calls(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
        pending: &[String],
    ) -> Result<Vec<(String, String)>, TaskError> {
        let message = self.assistant_message(rt, assistant).await?;
        Ok(pending_of(message.as_ref(), pending))
    }

    /// 发起调用的那条 assistant 消息（entry 里没有就是 `None`）。
    pub(super) async fn assistant_message(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
    ) -> Result<Option<AssistantMessage>, TaskError> {
        let entry = rt
            .entry(assistant)
            .await?
            .ok_or_else(|| TaskError::new(format!("entry {assistant} does not exist")))?;
        Ok(entry
            .model
            .iter()
            .flatten()
            .find_map(|message| match message {
                Message::Assistant(message) => Some(message.clone()),
                _ => None,
            }))
    }

    /// 这一轮的工具都终结了：在 postTools boundary 把 run 交给下一个 generation；选中的 reset
    /// 把它变成 final，当前 run 以 `reset` 收场（它的上下文在回答之前被切掉了）。
    pub(super) async fn finish_round(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let modes = self.modes();
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                hand_to_next_generation(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &mut boundary,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": assistant }))))
            })
        })
        .await?;
        Ok(())
    }
}

/// 一轮收尾在 postTools boundary：把 run 交给下一个 generation；选中的 reset 把它变成 final，
/// 当前 run 以 `reset` 收场（它的上下文在回答之前被切掉了）。
pub(super) async fn hand_to_next_generation(
    tx: &mut crate::durable::tx::Tx,
    this: &GenerationTask,
    conversation: ConversationId,
    live: &mut live::LiveState,
    task: TaskId,
    boundary: &mut inbox::Boundary,
) -> Result<(), DurableError> {
    let now = tx.now();
    let result = inbox::apply_boundary(tx, boundary, At::PostTools, now).await?;
    if result.reset {
        report::end_run(
            tx,
            this,
            conversation,
            live,
            task,
            &unanswered("reset", None),
        )
        .await?;
        if !result.users.is_empty() {
            inbox::start_run(tx, this, conversation, live, result.users).await?;
        }
    } else {
        live.tools = None;
        let run_of = live
            .run
            .as_ref()
            .and_then(|run| run.inputs.first().copied());
        let next = inbox::create_generation(tx, this, conversation, run_of).await?;
        if let Some(run) = live.run.as_mut()
            && run.task == task
        {
            run.inputs.extend(result.users);
            run.task = next;
        }
    }
    Ok(())
}

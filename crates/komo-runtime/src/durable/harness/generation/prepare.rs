//! `prepare` 阶段：装配请求（系统段、工具表、模型、预算），按窗口判压缩与衰减，处理上下文编辑的回退。

use super::*;

/// `prepare` 是从什么恢复的：等过的阻塞压缩与它的起因。
pub(super) struct Resumed {
    pub(super) empty_timeouts: u32,
    pub(super) compacted: Option<TaskId>,
    pub(super) overflow: Option<String>,
    pub(super) threshold: bool,
    pub(super) quota_since: Option<i64>,
}

/// 追加 `drafts` 之后，请求里第一条被换了视图的消息（工具结果被衰减、记忆召回块被遗忘改写）
/// 的下标（Anthropic 缓存断点要补在它之前）。追加的 entry 在模拟里按顺序编号，推导出来的消息
/// 与现在的逐条比；system 消息另有回放，不算。
pub(super) fn first_revised(
    conversation: ConversationId,
    entries: &[EntryRecord],
    view: &komo_kernel::durable::ContextView,
    drafts: &[EntryDraft],
) -> Option<usize> {
    let mut simulated = entries.to_vec();
    let mut next = entries.last().map_or(0, |entry| entry.id.get());
    for draft in drafts {
        next += 1;
        let mut record = EntryRecord::new(EntryId::new(next), conversation, draft.kind.clone());
        record.model = draft.model.clone();
        record.edits = draft.edits.clone();
        simulated.push(record);
    }
    let after = derive_context(&simulated, None).messages;
    after
        .iter()
        .zip(&view.messages)
        .position(|(new, old)| !new.is_system() && new != old)
}

impl GenerationTask {
    pub(super) async fn prepare(
        &self,
        rt: &TaskRuntime,
        attempt: u32,
        resumed: Resumed,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let Resumed {
            empty_timeouts,
            compacted,
            overflow,
            threshold,
            quota_since,
        } = resumed;
        // 阻塞压缩回来了：读一次它的结局（spec §8.3）。有摘要，或阈值压缩"没有可收的"，接着
        // 这一轮；超长救不回来、压缩失败 / 被 abort 都以 `model_error` 收场，不发请求。
        let mut overflow_note = false;
        if let Some(task) = compacted
            && (overflow.is_some() || threshold)
        {
            let outcome = rt
                .outcomes(&[task])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| TaskError::new("the awaited compaction has no outcome"))?;
            let settled = compaction::task::settled(&outcome);
            let proceed = match &settled {
                Settled::Done { summary } => *summary || overflow.is_none(),
                Settled::Broke(_) => false,
            };
            if !proceed {
                let text = overflow.unwrap_or_else(|| match settled {
                    Settled::Broke(text) => text,
                    Settled::Done { .. } => "Compaction produced no summary".to_owned(),
                });
                return self.fail_run(rt, "model_error", text, None).await;
            }
            if overflow.is_some() {
                overflow_note = true;
            }
        }

        let context = rt.context_snapshot(conversation).await?;
        let entries = &context.entries;
        let view = &context.view;
        let overflow_line = overflow_note.then(|| {
            format!(
                "[komo] 上下文超出窗口，已压缩到 {} token。",
                cost::format_u64(estimate_messages_tokens(&view.messages))
            )
        });
        let now = rt.now()?;
        let live = compaction::read_live(rt, conversation).await?;
        let (setup, added, csetup) = match self
            .deps
            .hooks
            .prepare(ContextRequest {
                conversation,
                run: live
                    .run
                    .as_ref()
                    .and_then(|run| run.inputs.first().copied()),
                entries,
                view,
                now,
            })
            .await
        {
            Ok(setup) => setup,
            Err(HookError::NoModel(message)) => {
                return self.fail_run(rt, "no_model", message, None).await;
            }
            Err(HookError::Failed(message)) => return Err(TaskError::new(message)),
        };

        let mut drafts = plan_system_entries(
            &entries,
            &view,
            &setup.sections,
            &setup.tools.definitions(),
            now,
        );
        // 模型自己登记的上下文编辑（`tools.context`）：转成一条 write entry，与这一圈的 checkpoint
        // 同一次提交追加；登记在同一次提交里清掉。
        let pending_edits = context_edit::read_pending(rt, conversation).await?;
        let mut edit_lines: Vec<String> = Vec::new();
        let mut processed_edits: Vec<u64> = Vec::new();
        let mut edited = false;
        if !pending_edits.is_empty() {
            let adoption = context_edit::adopt(view, &pending_edits, now);
            edited = adoption.draft.is_some();
            drafts.extend(adoption.draft);
            edit_lines = adoption.lines;
            processed_edits = adoption.processed;
        }
        let revises = edited || added.iter().any(|draft| !draft.edits.is_empty());
        drafts.extend(added);

        // 本圈所有 `[komo]` 附注合并进同一条 `komo.note`（meter 放首行）。
        let mut note_lines: Vec<String> = Vec::new();
        let mut note_data = Map::new();
        let has_price = setup.model.price.is_some();
        if let Some(run) = live.run.as_ref() {
            if run.rounds > run.metered_round {
                // provider 没报上下文用量时按消息估，行里标 ≈；分母是真正会压缩的地方
                // （worker 取它自己的预算与主阈值的小者），压缩关着时才用模型窗口。
                let reported = context.online_state(None).last_context_tokens;
                let ctx_tokens =
                    reported.unwrap_or_else(|| estimate_messages_tokens(&view.messages));
                let threshold = csetup
                    .enabled
                    .then(|| csetup.settings.threshold(&setup.model));
                note_lines.push(cost::format_meter_line(cost::MeterInput {
                    turn: run.rounds,
                    context: ctx_tokens,
                    context_estimated: reported.is_none(),
                    window: threshold.or(setup.model.context_window),
                    model_window: setup.model.context_window,
                    usage: run.usage,
                    has_price,
                    run_cost: run.cost_usd.unwrap_or(0.0),
                    elapsed_ms: now - run.started_at,
                }));
                note_data.insert("meter".into(), json!(true));
            }
            note_lines.extend(run.notes.iter().cloned());
        }
        if let Some(line) = overflow_line {
            note_lines.push(line);
        }
        if !edit_lines.is_empty() {
            note_lines.extend(edit_lines);
            note_data.insert("contextEdit".into(), json!(true));
        }
        // 同一个调用原样连发了一串：补一句提醒（只追加，不改前缀）。提醒本身含提示文字，
        // 下一轮会截断这一串；普通 meter 附注不会截断。
        if let Some((count, tool, repeated_error)) = identical_streak(&view.messages)
            && count >= NUDGE_AFTER_IDENTICAL_CALLS
        {
            note_lines.push(nudge_text(count, &tool, repeated_error));
            note_data.insert("count".into(), json!(count));
            note_data.insert("tool".into(), json!(tool));
        }
        if let Some(run) = live.run.as_ref() {
            super::super::working::checkpoint(run, entries, &mut note_lines, &mut note_data);
        }
        super::super::working::inject(rt, entries, view, &drafts, &mut note_lines, &mut note_data)
            .await?;
        if !note_lines.is_empty() {
            drafts.push(entries::note_draft(
                &note_lines,
                Value::Object(note_data),
                now,
            ));
        }

        // 压缩判断（spec §8.3 / §8.7）：这个生成还没等过压缩才判。
        let mut decayed = false;
        // 刚采用了模型自己的编辑：上下文刚被它减过，估价还是编辑之前的，这一圈不判压缩——
        // 下一圈按真实用量再判。
        if compacted.is_none() && !edited {
            let online = context.online_state(compaction::refused_after(&live));
            let planned: Vec<Message> = drafts
                .iter()
                .flat_map(|draft| draft.model.iter().flatten().cloned())
                .collect();
            let plan = compaction::plan(PlanInput {
                entries: &entries,
                view: &view,
                planned: &planned,
                online: &online,
                setup: &csetup,
                model: &setup.model,
                decay: setup.tools.env.projection.decay,
            });
            match plan {
                Plan::Nothing => {}
                Plan::Compact { decision } => {
                    return self
                        .wait_for_compaction(rt, attempt, empty_timeouts, decision)
                        .await;
                }
                Plan::Decay {
                    candidates,
                    decision,
                } => {
                    let mut draft = EntryDraft::new(DECAY_ENTRY_KIND);
                    draft.edits = decay_edits(&candidates);
                    draft.data = Some(json!({
                        "decayed": candidates.iter().map(|c| c.entry).collect::<Vec<_>>(),
                        "debt": decision.debt(),
                        "decision": decision,
                    }));
                    drafts.insert(0, draft);
                    decayed = true;
                }
            }
        }
        let revised_from = (revises || decayed)
            .then(|| first_revised(conversation, entries, view, &drafts))
            .flatten();

        let newest = entries.last().map(|entry| entry.id);
        let request = Checkpoint::Request {
            attempt,
            empty_timeouts,
            compacted,
            revised_from,
            model: setup.model.clone(),
            // 提交里会换成最后一条 system entry 的 ID。
            cutoff: newest.unwrap_or(EntryId::new(0)),
            limits: Limits {
                retry: setup.budget.retry,
                max_tokens: setup.budget.max_tokens,
            },
            cache_key: setup.cache_key.clone(),
            max_output_tokens: setup.max_output_tokens,
            fallback: setup.fallback,
            quota_since,
        };
        let budget = setup.budget;
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                if let Some(run) = live.run.as_ref()
                    && run.task == task.id()
                    && let Some(message) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: true,
                            max_rounds: budget.max_rounds,
                            max_tokens: budget.max_tokens,
                        },
                    )
                {
                    // 非正常收尾要放排队的输入：表读（head）先于第一次表写，这里还没写过。
                    let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("budget", Some(&message)),
                        successor,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(message, "budget", None)));
                }
                let mut cutoff = newest;
                for draft in drafts {
                    cutoff = Some(tx.append_entry(conversation, draft).await?.id);
                }
                let Some(cutoff) = cutoff else {
                    return Err(DurableError::rejected(format!(
                        "Conversation {conversation} has no entries to send"
                    )));
                };
                if !processed_edits.is_empty() {
                    context_edit::retire_in(tx, conversation, &processed_edits).await?;
                }
                let mut live_dirty = false;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                    && (run.rounds > run.metered_round || !run.notes.is_empty())
                {
                    run.metered_round = run.rounds;
                    run.notes.clear();
                    live_dirty = true;
                }
                let expected = GenerationLive {
                    attempt,
                    message: None,
                    retry: None,
                };
                if live.generation.as_ref() != Some(&expected) {
                    live.generation = Some(expected);
                    live_dirty = true;
                }
                if live_dirty {
                    live::store(tx, conversation, &live).await?;
                }
                let mut request = request;
                if let Checkpoint::Request { cutoff: slot, .. } = &mut request {
                    *slot = cutoff;
                }
                Ok(Some(running(encode(&request))))
            })
        })
        .await?;
        Ok(())
    }

    /// 越过阻塞阈值：建一个生成拥有的压缩并 `waiting`（spec §8.3）。
    pub(super) async fn wait_for_compaction(
        &self,
        rt: &TaskRuntime,
        attempt: u32,
        empty_timeouts: u32,
        decision: komo_kernel::compaction::CompactionDecision,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let compaction_task = self.compaction.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                let id = compaction::task::create(
                    tx,
                    &compaction_task,
                    conversation,
                    &mut live,
                    &compaction::Input::new(Reason::Threshold, Some(decision)),
                    Some(task.id()),
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts,
                    compacted: Some(id),
                    overflow: None,
                    threshold: true,
                    quota_since: None,
                };
                Ok(Some(waiting(encode(&checkpoint), vec![id])))
            })
        })
        .await?;
        Ok(())
    }

    /// 上下文超长：能救就追加错误 entry、建阻塞压缩并 `waiting`，返回 `true`；救不了
    /// （这个生成已经压过、刚压成摘要还没有成功的请求、切不出可收的一段）返回 `false`，调用方
    /// 照旧失败。这次恢复请求不算重试预算：`attempt` 原样带回 `prepare`。
    pub(super) async fn start_overflow_compaction(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: &AssistantMessage,
        text: &str,
    ) -> Result<bool, TaskError> {
        if request.compacted.is_some() {
            return Ok(false);
        }
        let conversation = rt.conversation();
        let csetup = match self.deps.hooks.compaction(conversation).await {
            Ok(csetup) => csetup,
            // 拿不到设置就救不了：照旧按超长失败。
            Err(_) => return Ok(false),
        };
        let context = rt.context_snapshot(conversation).await?;
        let view = &context.view;
        let online = context.online_state(None);
        let Some((decision, _)) = compaction::plan_overflow(&view, &online, &csetup.settings)
        else {
            return Ok(false);
        };
        tracing::warn!(attempt = request.attempt, "上下文超长，压缩一次后重发");
        let attempt = request.attempt;
        let message = message.clone();
        let text = text.to_owned();
        let compaction_task = self.compaction.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                live.generation = None;
                let id = compaction::task::create(
                    tx,
                    &compaction_task,
                    conversation,
                    &mut live,
                    &compaction::Input::new(Reason::Overflow, Some(decision)),
                    Some(task.id()),
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts: 0,
                    compacted: Some(id),
                    overflow: Some(text),
                    threshold: false,
                    quota_since: None,
                };
                Ok(Some(waiting(encode(&checkpoint), vec![id])))
            })
        })
        .await?;
        Ok(true)
    }

    /// 模型 API 拒收了请求，而上下文里有一条还没被接受过的自管编辑（`tools.context`，
    /// `docs/lean.md` §4.7）：追加失败的 assistant entry 与一条退回编辑的 write entry（每个目标
    /// 恢复到编辑之前的视图），附注说明，回到 `prepare` 重发——这次不占重试预算。退回过的不再退
    /// （拒收一直拒收就照常失败，不转圈）。返回 `true` = 已退回。
    pub(super) async fn revert_context_edit(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: &AssistantMessage,
        text: &str,
    ) -> Result<bool, TaskError> {
        let conversation = rt.conversation();
        let context = rt.context_snapshot(conversation).await?;
        let Some(bad) = unaccepted_edit(&context.entries) else {
            return Ok(false);
        };
        let edits = revert_edits(&context.entries, bad);
        let bad_id = bad.id;
        tracing::warn!(attempt = request.attempt, edit = %bad_id, "上下文编辑被模型 API 拒收，退回");
        let line = format!("[komo] 上下文编辑被模型 API 拒绝，已退回：{text}");
        let data = json!({ "revert": bad_id.get(), "error": text });
        let attempt = request.attempt;
        let compacted = request.compacted;
        let message = message.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                let mut draft = EntryDraft::new(CONTEXT_EDIT_ENTRY_KIND).with_data(data);
                draft.edits = edits;
                tx.append_entry(conversation, draft).await?;
                live.generation = None;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.notes.push(line);
                }
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts: 0,
                    compacted,
                    overflow: None,
                    threshold: false,
                    quota_since: None,
                };
                Ok(Some(running(encode(&checkpoint))))
            })
        })
        .await?;
        Ok(true)
    }

    // ------------------------------------------------------------------ request
}

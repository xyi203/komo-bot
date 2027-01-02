//! `request` 阶段：发请求、分类结果（成功 / 截断 / 错误）、重试、续写被截断的回答、等额度。

use super::*;

impl GenerationTask {
    pub(super) async fn request(
        &self,
        rt: &TaskRuntime,
        request: RequestCheckpoint,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let attempt = request.attempt;
        // 重启回到这里：上一次中断留下的部分回复转成 aborted entry，再重发。
        // 从 `prepare` 正常进来时 `live.generation` 已是期望值且没有遗留 partial，直接短路不写存储；
        // 保留 `rt.commit` 以维持 `gated(&invocation)` 的任务状态与取消检查，并兼容旧 checkpoint。
        rt.commit(move |tx, _| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                let expected = GenerationLive {
                    attempt,
                    message: None,
                    retry: None,
                };
                if live.generation.as_ref() == Some(&expected) {
                    return Ok(None);
                }
                live::convert_partial(tx, conversation, &mut live).await?;
                live.generation = Some(expected);
                live::store(tx, conversation, &live).await?;
                Ok(None)
            })
        })
        .await?;

        let view = rt.context(conversation, Some(request.cutoff)).await?;
        let images = if view.messages.iter().any(has_image) {
            self.deps
                .hooks
                .request_images(conversation)
                .await
                .map_err(|e| TaskError::new(e.to_string()))?
        } else {
            None
        };
        let result = self
            .stream(rt, &request, &view.messages, images.as_deref())
            .await?;
        // 取消 / 关闭：committed 状态由 abort 或重开后的这个阶段处理。
        let message = match result {
            Ok(message) => message,
            Err(error) => return self.classify_error(rt, &request, error).await,
        };
        self.classify(rt, &request, message).await
    }

    /// 流一次请求，部分回复最多每 `partial_interval` 提交一次；返回前停掉节流并等在飞的提交
    /// 落地，所以不会有过期的部分回复落在结局之后。取消赢了就是 `Err`。
    pub(super) async fn stream(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        messages: &[Message],
        images: Option<&dyn komo_llm::ImageResolver>,
    ) -> Result<Result<AssistantMessage, LlmError>, TaskError> {
        let interval = self.deps.settings().partial_interval;
        let latest: Arc<Mutex<Option<AssistantMessage>>> = Arc::default();
        let stop = CancellationToken::new();
        let committer = tokio::spawn(commit_partials(
            rt.clone(),
            latest.clone(),
            stop.clone(),
            interval,
            request.attempt,
        ));
        let model_request =
            ModelRequest::new(&request.model, messages).with_options(RequestOptions {
                images,
                cache_key: request.cache_key.as_deref(),
                max_output_tokens: request.max_output_tokens,
                revised_from: request.revised_from,
                // 快照只有 `commit_partials` 每个间隔取一次，多造的直接被覆盖。
                progress_interval: Some(interval),
                role: None,
            });
        let sink = latest.clone();
        let mut progress = move |partial: &AssistantMessage| {
            // 开头没有内容的部分回复（provider 的 `start` 帧）什么都不展示。
            if !partial.content.is_empty() {
                *sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(partial.clone());
            }
        };
        let cancelled = rt.cancelled();
        let result = tokio::select! {
            biased;
            _ = cancelled.cancelled() => None,
            result = self.deps.stream.stream(&model_request, &mut progress) => Some(result),
        };
        stop.cancel();
        let _ = committer.await;
        result.ok_or_else(|| TaskError::new("the generation was cancelled"))
    }

    /// 终态回复分类（一次提交，同时清掉部分回复）。
    pub(super) async fn classify(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
    ) -> Result<(), TaskError> {
        match message.stop_reason {
            StopReason::ToolUse | StopReason::Stop => {
                let calls = entries_tool_calls(&message);
                if message.stop_reason == StopReason::ToolUse && !calls.is_empty() {
                    self.start_tool_round(rt, request, message, calls).await
                } else if calls.is_empty() && !answer_said(&message) {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(EMPTY_REPLY));
                    self.fail_with_message(rt, message, EMPTY_REPLY.to_owned())
                        .await
                } else {
                    self.answer(rt, request, message).await
                }
            }
            StopReason::Length => {
                let calls = entries_tool_calls(&message);
                if !calls.is_empty() {
                    return self
                        .retry_truncated_calls(rt, request, message, calls)
                        .await;
                }
                // 有字的截断：落账、补一句"接着写"，交给下一个生成（次数用完在里面按失败收场）。
                if answer_said(&message) {
                    return self.continue_truncated_answer(rt, request, message).await;
                }
                // 只有思考、没有字的截断：这一条不进之后的上下文，任务失败。
                let mut message = message;
                message.stop_reason = StopReason::Error;
                message
                    .extra
                    .insert("errorMessage".into(), json!(TRUNCATED));
                self.fail_with_message(rt, message, TRUNCATED.to_owned())
                    .await
            }
            StopReason::Error | StopReason::Aborted | StopReason::Deferred => {
                let text = message
                    .extra
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .map_or_else(
                        || {
                            format!(
                                "Model response ended with stop reason {:?}",
                                message.stop_reason
                            )
                        },
                        str::to_owned,
                    );
                self.fail_with_message(rt, message, text).await
            }
        }
    }

    /// 带工具调用的回复被输出上限截断：保留这条 assistant entry，给每个调用落一条错误结果
    /// （不执行任何一个），同一次提交里交给下一个 generation，让模型自己重发。assistant 与
    /// 结果 entry 同在一次提交里，所以重启前后上下文一致。连续 [`MAX_TRUNCATIONS`] 次之后
    /// 再截断，按不带调用的截断那样失败。
    pub(super) async fn retry_truncated_calls(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        calls: Vec<(String, String)>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let limits = request.limits.clone();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let given_up = live
                    .run
                    .as_ref()
                    .is_some_and(|run| run.task == task.id() && run.truncations >= MAX_TRUNCATIONS);
                if given_up {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(TRUNCATED));
                    append_assistant(tx, conversation, message).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("model_error", Some(TRUNCATED)),
                        boundary,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(TRUNCATED.to_owned(), "model_error", None)));
                }
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                for (call_id, name) in &calls {
                    entries::append_harness_error(
                        tx,
                        conversation,
                        call_id,
                        name,
                        "truncated",
                        TRUNCATED_CALL,
                    )
                    .await?;
                }
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations += 1;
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
                            boundary,
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                live.generation = None;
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
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// 有字的回复被输出上限截断：这条 assistant entry 照常落账（进之后的上下文），把续写附注
    /// 记进 `run.notes`（在下一圈 `prepare` 与 meter 合并进同一条 `komo.note`），同一次提交里
    /// 交给下一个生成。连续 [`MAX_CONTINUATIONS`] 次之后再截断就失败。
    pub(super) async fn continue_truncated_answer(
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
        let limits = request.limits.clone();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let given_up = live.run.as_ref().is_some_and(|run| {
                    run.task == task.id() && run.truncations >= MAX_CONTINUATIONS
                });
                if given_up {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(TRUNCATED));
                    append_assistant(tx, conversation, message).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("model_error", Some(TRUNCATED)),
                        boundary,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(TRUNCATED.to_owned(), "model_error", None)));
                }
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations += 1;
                    run.continued.push(entry.id);
                    run.notes.push(CONTINUE_PROMPT.to_owned());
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
                            boundary,
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                live.generation = None;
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
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// `ModelStream` 报错：能退避的写下到点时刻回到 `prepare`，不能的（或预算用完）失败。
    pub(super) async fn classify_error(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        error: LlmError,
    ) -> Result<(), TaskError> {
        let text = error.to_string();
        let message = error_message(&request.model, &text, rt.now()?);
        if is_context_overflow(&error)
            && self
                .start_overflow_compaction(rt, request, &message, &text)
                .await?
        {
            return Ok(());
        }
        // 请求被模型 API 拒收（不是超长、不是限流这类"再发一次会好"的）：若上下文里有一条还没被接受
        // 过的自管编辑，先退回它。
        if matches!(error, LlmError::Rejected { .. })
            && retry_cause(&error).is_none()
            && !is_context_overflow(&error)
            && self
                .revert_context_edit(rt, request, &message, &text)
                .await?
        {
            return Ok(());
        }
        let empty_timeouts = if matches!(error, LlmError::Timeout) {
            request.empty_timeouts + 1
        } else {
            0
        };
        let cause = retry_cause(&error);
        let retryable = cause.is_some();
        let quota = match retryable {
            true => quota::classify(&error, rt.now()?, request.quota_since),
            false => Quota::No,
        };
        if retryable
            && let Some(name) = &request.fallback
            && let Some(why) = match quota {
                Quota::Wait { .. } | Quota::TooLong { .. } => Some("模型额度用完了".to_owned()),
                Quota::No if fallback::due(request.attempt, &request.limits.retry) => {
                    Some(format!("模型连续 {} 次请求失败", request.attempt))
                }
                Quota::No => None,
            }
            && self
                .switch_to_fallback(rt, request, &message, &text, name, why)
                .await?
        {
            return Ok(());
        }
        if empty_timeouts >= 3 {
            return self
                .fail_with_message(
                    rt,
                    message,
                    format!(
                        "连续 3 次在 {} 秒内没收到数据",
                        request.model.timeout_secs.max(1)
                    ),
                )
                .await;
        }
        match quota {
            Quota::No => {}
            Quota::Wait {
                since,
                resumes_at,
                until,
            } => {
                return self
                    .wait_for_quota(rt, request, message, text, since, resumes_at, until)
                    .await;
            }
            Quota::TooLong { resumes_at } => {
                let reason = format!(
                    "模型额度用完，要到 {}才恢复，等得太久，不再自动续跑：{text}",
                    quota::clock_text(resumes_at)
                );
                return self.fail_with_message(rt, message, reason).await;
            }
        }
        if retryable && request.limits.retry.allows_another(request.attempt) {
            let conversation = rt.conversation();
            let attempt = request.attempt;
            let compacted = request.compacted;
            // 429 带了 Retry-After 就至少等它要的那么久（长的已经按等额度处理了）；没带照指数退避。
            let wait = komo_llm::retry_after_ms(&error)
                .unwrap_or(0)
                .max(request.limits.retry.delay_ms(attempt));
            let until = rt.now()? + wait as i64;
            tracing::warn!(attempt, until, %error, "模型请求失败，持久化退避后再试");
            return rt
                .commit(move |tx, _| {
                    Box::pin(async move {
                        let mut live = live::load(tx, conversation).await?;
                        append_assistant(tx, conversation, message).await?;
                        live.generation = Some(GenerationLive {
                            attempt,
                            message: None,
                            retry: Some(RetryLive {
                                at: until,
                                error: text,
                                cause,
                            }),
                        });
                        live::store(tx, conversation, &live).await?;
                        Ok(Some(running(encode(&Checkpoint::Retry {
                            attempt,
                            empty_timeouts,
                            until,
                            compacted,
                            quota_since: None,
                        }))))
                    })
                })
                .await
                .map_err(Into::into);
        }
        let reason = if retryable {
            format!(
                "重试预算已用完（{}/{}）：{text}",
                request.attempt, request.limits.retry.max_attempts
            )
        } else {
            text
        };
        self.fail_with_message(rt, message, reason).await
    }

    /// 主模型用不了：记下这条 run 改用备用模型，从头数重试，回到 `prepare`——窗口、压缩阈值都按
    /// 备用模型重算，所以这一轮压过也允许再压。返回 `false` = 不在 run 里，没换。
    async fn switch_to_fallback(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: &AssistantMessage,
        error: &str,
        name: &str,
        why: String,
    ) -> Result<bool, TaskError> {
        let conversation = rt.conversation();
        if compaction::read_live(rt, conversation).await?.run.is_none() {
            return Ok(false);
        }
        tracing::warn!(attempt = request.attempt, fallback = name, %error, "{why}，换备用模型");
        let now = rt.now()?;
        // 等额度的那次已经写过失败的 entry。
        let message = request.quota_since.is_none().then(|| message.clone());
        let name = name.to_owned();
        rt.commit(move |tx, _| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                if let Some(message) = message {
                    append_assistant(tx, conversation, message).await?;
                }
                fallback::switch(tx, conversation, &mut live, &name, &why, now).await?;
                live.generation = None;
                live::store(tx, conversation, &live).await?;
                Ok(Some(running(encode(&Checkpoint::prepare(1, None, 0)))))
            })
        })
        .await?;
        Ok(true)
    }

    /// 额度用完：写下恢复时刻挂着，到点探一次。失败的 assistant entry 与给用户看的那句话只在这次
    /// 等待开头写一次，之后的探测不再往对话里添东西。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn wait_for_quota(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        error: String,
        since: i64,
        resumes_at: i64,
        until: i64,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let now = rt.now()?;
        let attempt = request.attempt;
        let compacted = request.compacted;
        let first = request.quota_since.is_none();
        tracing::warn!(resumes_at, until, %error, "模型额度用完，挂着等恢复");
        rt.commit(move |tx, _| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                if first {
                    append_assistant(tx, conversation, message).await?;
                    quota::announce(tx, conversation, now, resumes_at).await?;
                }
                live.generation = Some(GenerationLive {
                    attempt,
                    message: None,
                    retry: Some(RetryLive {
                        at: resumes_at,
                        error,
                        cause: Some(RetryCause::RateLimited),
                    }),
                });
                live::store(tx, conversation, &live).await?;
                Ok(Some(running(encode(&Checkpoint::Retry {
                    attempt,
                    empty_timeouts: 0,
                    until,
                    compacted,
                    quota_since: Some(since),
                }))))
            })
        })
        .await?;
        Ok(())
    }
}

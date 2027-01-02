//! 子调用：嵌套任务的准入、等待与汇总（`impl Script`），以及它们的 document（`komo.nested`）读、退役。

use super::*;

impl Script {
    pub(super) fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 锁住宿主的致命错误：之后任何子调用都不再执行。
    pub(super) fn lock_fatal(&self, error: ToolError) {
        self.state().fatal.get_or_insert(error);
    }

    /// 已记下的调用与图，按序号排好（不取走：让出之后还会接着记）。
    pub(super) fn sorted(&self) -> (Vec<NestedCall>, Vec<ImageRef>) {
        let state = self.state();
        let mut calls = state.calls.clone();
        calls.sort_by_key(|(index, _)| *index);
        let mut images = state.images.clone();
        images.sort_by_key(|(index, _)| *index);
        (
            calls.into_iter().map(|(_, call)| call).collect(),
            images.into_iter().map(|(_, image)| image).collect(),
        )
    }

    /// 给下一次调用分序号。在 worker 发来调用的那一刻做。
    pub(super) fn reserve(&self) -> usize {
        let mut state = self.state();
        state.cursor += 1;
        state.cursor
    }

    /// 给下一次调用分序号并同步放入准入队列。在 worker 发来调用的那一刻做，不等 future 被轮询。
    pub(super) fn enqueue(
        &self,
        name: String,
        mut args: Value,
    ) -> (
        usize,
        String,
        Value,
        oneshot::Receiver<Result<(String, TaskId), AdmitFailure>>,
    ) {
        if name == "bash"
            && let Some(map) = args.as_object_mut()
        {
            map.entry("timeout_secs")
                .or_insert_with(|| json!(self.bash_timeout_secs));
        }
        let index = self.reserve();
        let (tx, rx) = oneshot::channel();
        self.admit_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .insert(
                index,
                PendingAdmit {
                    name: name.clone(),
                    args: args.clone(),
                    reply: tx,
                },
            );
        (index, name, args, rx)
    }

    /// 脚本里的第 `index` 次工具调用（`docs/codemode.md` §5）。错误就是交给脚本的 `ToolError` 正文；
    /// 结果不明或宿主自己出错时锁住 fatal，之后的调用一律不再执行，脚本接住异常也解不开。
    pub(super) async fn nested_call(
        &self,
        index: usize,
        name: String,
        args: Value,
        rx: oneshot::Receiver<Result<(String, TaskId), AdmitFailure>>,
    ) -> Result<Value, String> {
        let started = Instant::now();
        let preview = truncate(&args.to_string(), ARGS_PREVIEW);
        let arguments = bounded_args(&args);
        let shown = (preview, arguments);
        let result = self.admit_and_wait_at(rx).await;
        let result = match result {
            Ok(result) => {
                let images = result.images.iter().cloned().map(|image| (index, image));
                self.state().images.extend(images);
                result
            }
            Err(error) => {
                let message = error.to_string();
                let unknown = error.is_uncertain();
                self.lock_fatal(error);
                let reply = Err(message.clone());
                self.record_call(index, name, shown, started, &reply, None, unknown);
                return Err(message);
            }
        };
        let result = missing_file_as_value(&name, result);
        let reply = if result.uncertain {
            let message = result
                .error
                .clone()
                .unwrap_or_else(|| "子调用结果不明；停止脚本后续调用".into());
            self.lock_fatal(uncertain(message));
            Err("子调用结果不明；停止脚本后续调用".to_owned())
        } else {
            result.script_result()
        };
        let unknown = result.uncertain;
        self.record_call(index, name, shown, started, &reply, Some(&result), unknown);
        reply
    }

    /// `shown` 是参数的两种样子：截断的文字（给模型摘要）与收窄的值（给界面）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_call(
        &self,
        index: usize,
        tool: String,
        shown: (String, Value),
        started: Instant,
        reply: &Result<Value, String>,
        result: Option<&NestedResult>,
        uncertain: bool,
    ) {
        let (args, arguments) = shown;
        let is_bash = tool == "bash";
        let detached = result
            .filter(|_| is_bash)
            .and_then(|result| result.value.as_ref())
            .and_then(|value| {
                let inner = &value["result"];
                let short = inner["detached_short"]
                    .as_str()
                    .or_else(|| inner["detached"].as_str())?;
                Some((
                    short.to_owned(),
                    value["text"].as_str().unwrap_or_default().to_owned(),
                ))
            });
        let call = NestedCall {
            id: nested_key(index),
            tool,
            args,
            arguments,
            uncertain,
            ok: reply.is_ok(),
            status: result
                .filter(|_| reply.is_ok())
                .and_then(NestedResult::status),
            output: result.and_then(|result| result.output.clone()),
            elapsed_ms: started.elapsed().as_millis() as u64,
            error: reply.as_ref().err().cloned(),
            exit_code: result
                .filter(|_| is_bash)
                .and_then(|result| result.value.as_ref())
                .filter(|value| value["result"]["timed_out"] != true)
                .and_then(|value| value["result"]["exit_code"].as_i64()),
            detached: detached.as_ref().map(|(short, _)| short.clone()),
            detached_text: detached.map(|(_, text)| text),
            missing: false,
        };
        let call = NestedCall {
            missing: read_missing(
                &call.tool,
                call.status,
                result.and_then(|result| result.error.as_deref()),
            ),
            ..call
        };
        self.state().calls.push((index, call));
    }

    /// 脚本被杀、崩了的时候，在跑的调用的 future 随之丢掉，来不及 `record_call`：它们的结果在
    /// 名下的 document 里（abort 时落的），补进清单，结果里才看得到被终止的是什么。
    pub(super) fn record_unfinished(&self, docs: &[NestedDoc]) {
        let mut state = self.state();
        for (position, doc) in docs.iter().enumerate() {
            let index = position + 1;
            if state.calls.iter().any(|(known, _)| *known == index) {
                continue;
            }
            let result = doc.result.as_ref();
            state.calls.push((
                index,
                NestedCall {
                    id: nested_key(index),
                    tool: doc.name.clone(),
                    args: truncate(&doc.arguments.to_string(), ARGS_PREVIEW),
                    arguments: bounded_args(&doc.arguments),
                    uncertain: true,
                    ok: false,
                    status: None,
                    output: result.and_then(|result| result.output.clone()),
                    elapsed_ms: 0,
                    error: result.and_then(|result| result.error.clone()),
                    exit_code: None,
                    detached: None,
                    detached_text: None,
                    missing: false,
                },
            ));
        }
    }

    /// 等待准入（由单个 leader 按序号批量原子提交），拿到任务 ID 后并发等待结果。
    pub(super) async fn admit_and_wait_at(
        &self,
        rx: oneshot::Receiver<Result<(String, TaskId), AdmitFailure>>,
    ) -> Result<NestedResult, ToolError> {
        let (key, id) = self.wait_admitted(rx).await?;
        self.wait_nested(&key, id).await
    }

    /// 等自己的准入回执；若抢到 `admit_lock` 且还没被前任 leader 提交，就做一次有序微批提交。
    async fn wait_admitted(
        &self,
        mut rx: oneshot::Receiver<Result<(String, TaskId), AdmitFailure>>,
    ) -> Result<(String, TaskId), ToolError> {
        let outcome = loop {
            tokio::select! {
                biased;
                res = &mut rx => {
                    break match res {
                        Ok(outcome) => outcome,
                        Err(_) => Err(AdmitFailure::Host(DurableError::Closed)),
                    };
                }
                _guard = self.admit_lock.lock() => {
                    match rx.try_recv() {
                        Ok(outcome) => break outcome,
                        Err(oneshot::error::TryRecvError::Closed) => {
                            break Err(AdmitFailure::Host(DurableError::Closed));
                        }
                        Err(oneshot::error::TryRecvError::Empty) => {}
                    }
                    self.flush_admit_batch().await;
                    drop(_guard);
                    match rx.try_recv() {
                        Ok(outcome) => break outcome,
                        Err(oneshot::error::TryRecvError::Closed) => {
                            break Err(AdmitFailure::Host(DurableError::Closed));
                        }
                        Err(oneshot::error::TryRecvError::Empty) => {
                            tokio::task::yield_now().await;
                        }
                    }
                }
            }
        };
        match outcome {
            Ok(pair) => Ok(pair),
            Err(AdmitFailure::Tool(error)) => Err(error),
            Err(AdmitFailure::Host(error)) => Err(host_error(&self.stop, error).await),
        }
    }

    /// 在 `admit_lock` 保护下按 `next_index` 取出所有连续待准入项，原子批量提交。
    async fn flush_admit_batch(&self) {
        let (batch, end_next) = {
            let mut queue = self.admit_queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut batch = Vec::new();
            let mut idx = queue.next_index;
            while let Some(item) = queue.pending.remove(&idx) {
                batch.push((idx, item));
                idx += 1;
            }
            (batch, idx)
        };
        if batch.is_empty() {
            return;
        }
        if let Some(fatal) = self.state().fatal.clone() {
            for (_, item) in batch {
                let _ = item.reply.send(Err(AdmitFailure::Tool(fatal.clone())));
            }
            self.admit_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .next_index = end_next;
            return;
        }
        let mut keys = Vec::new();
        let mut requests = Vec::new();
        let mut valid_replies = Vec::new();
        let mut overflow_replies = Vec::new();
        for (index, item) in batch {
            if index <= MAX_CALLS {
                let key = nested_key(index);
                keys.push(key.clone());
                requests.push((key, item.name, item.args));
                valid_replies.push(item.reply);
            } else {
                overflow_replies.push(item.reply);
            }
        }
        if !requests.is_empty() {
            match self.admit_batch(requests).await {
                Ok(ids) => {
                    for (reply, (key, id)) in valid_replies
                        .into_iter()
                        .zip(keys.into_iter().zip(ids.into_iter()))
                    {
                        let _ = reply.send(Ok((key, id)));
                    }
                    for reply in overflow_replies {
                        let _ = reply.send(Err(AdmitFailure::Tool(uncertain(format!(
                            "codemode 子调用超过 {MAX_CALLS} 次"
                        )))));
                    }
                }
                Err(error) => {
                    for reply in valid_replies {
                        let _ = reply.send(Err(AdmitFailure::Host(error.clone())));
                    }
                    for reply in overflow_replies {
                        let _ = reply.send(Err(AdmitFailure::Host(error.clone())));
                    }
                }
            }
        } else {
            for reply in overflow_replies {
                let _ = reply.send(Err(AdmitFailure::Tool(uncertain(format!(
                    "codemode 子调用超过 {MAX_CALLS} 次"
                )))));
            }
        }
        self.admit_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_index = end_next;
    }

    /// 等嵌套任务终结，读它交付的结果。
    pub(super) async fn wait_nested(
        &self,
        key: &str,
        id: TaskId,
    ) -> Result<NestedResult, ToolError> {
        let record = match self.host.wait_for_task(id).await {
            Ok(record) => record,
            Err(error) => return Err(host_error(&self.stop, error).await),
        };
        let doc = match read_doc(&self.host, self.outer_id, key).await {
            Ok(doc) => doc,
            Err(error) => return Err(host_error(&self.stop, error).await),
        };
        if let Some(result) = doc.and_then(|doc| doc.result) {
            return Ok(result);
        }
        // 任务终结了，却没有结果：调度器自己写的 `faulted` / `orphaned`（没来得及写结果），做没做过
        // 不知道。
        Ok(NestedResult::from_scheduler(&match record.state {
            TaskState::Terminal {
                outcome: TaskOutcome::Faulted { error },
            } => error.message,
            TaskState::Terminal {
                outcome: TaskOutcome::Orphaned { reason },
            } => reason,
            other => format!("{:?}", other.status()),
        }))
    }

    /// 同一次提交里批量建嵌套任务与它们的 document 成员。嵌套任务是 conversation 名下的后台任务，
    /// 不是外层的子任务：外层让出、结算之后脚本还要建（结算了的任务不能再拥有新任务），外层也不该
    /// 因为名下还有活的调用而结算不了。收它们靠 document 里的任务 ID（[`abort_nested`]）。
    async fn admit_batch(
        &self,
        items: Vec<(String, String, Value)>,
    ) -> Result<Vec<TaskId>, DurableError> {
        let kind = self.kind.clone();
        let outer_call = self.outer_call.clone();
        let detach_at = self.detach_at;
        let conversation = self.host.conversation();
        let parent = self.outer_id;
        self.host
            .commit(move |tx| {
                Box::pin(async move {
                    let mut live = progress::load(tx, conversation).await?;
                    let slots = live.nested_tools.get_or_insert_with(Vec::new);
                    let mut ids = Vec::with_capacity(items.len());
                    for (key, name, args) in items {
                        let call_id = format!("{outer_call}/{key}");
                        let input = json!({
                            "kind": "nested",
                            "parent": parent,
                            "key": key,
                            "callId": call_id,
                            "name": name,
                            "arguments": args,
                            "detachAt": detach_at,
                        });
                        let id = tx
                            .create_task(
                                &kind,
                                input,
                                Ownership::Conversation,
                                TaskOptions {
                                    conversation: Some(conversation),
                                    background: true,
                                    ..TaskOptions::default()
                                },
                            )
                            .await?;
                        let mut slot = ToolSlot::pending(call_id, name.clone());
                        slot.task_id = Some(id);
                        slots.push(NestedToolSlot {
                            parent_task_id: parent,
                            slot,
                        });
                        let doc = NestedDoc {
                            task_id: id,
                            name,
                            arguments: args,
                            result: None,
                        };
                        tx.put_document(
                            nested_address(parent, &key),
                            NESTED_VERSION,
                            serde_json::to_value(&doc).expect("NestedDoc 可序列化"),
                        )
                        .await?;
                        ids.push(id);
                    }
                    progress::store(tx, conversation, &live).await?;
                    Ok(ids)
                })
            })
            .await
    }

    /// 脚本结束后的核对：宿主的致命错误、没交付结果的调用、结果不明的调用。
    pub(super) fn check_end(&self, set: &ToolSet, docs: &[NestedDoc]) -> Result<(), ToolError> {
        let reason = match &self.state().fatal {
            Some(error) => Some(error.to_string()),
            None => docs.iter().enumerate().find_map(|(position, doc)| {
                let key = nested_key(position + 1);
                match &doc.result {
                    None => Some(format!(
                        "子调用 {key} ({}) 被中断且没有交付结果；停止脚本",
                        doc.name
                    )),
                    Some(result) if result.uncertain => Some(format!(
                        "子调用 {key} ({}) 的结果不明：{}",
                        doc.name,
                        result.error.as_deref().unwrap_or("uncertain")
                    )),
                    Some(_) => None,
                }
            }),
        };
        match reason {
            None => Ok(()),
            Some(reason) => Err(uncertain(interruption(&reason, docs, |name| {
                is_outward(set, name)
            }))),
        }
    }
}

/// 外层 `outer` 名下所有嵌套调用的 document，按序号（`c1`、`c2`……连续，缺一个就到头）。
/// 线外点查，不再占用全局写锁循环扫 256 次。
pub(crate) async fn load_docs(
    host: &DetachedRuntime,
    outer: TaskId,
) -> Result<Vec<NestedDoc>, DurableError> {
    let mut docs = Vec::new();
    for index in 1..=MAX_CALLS {
        let address = nested_address(outer, &nested_key(index));
        let Some(record) = host.find_document(&address).await? else {
            break;
        };
        let doc: NestedDoc = serde_json::from_value(record.value)
            .map_err(|e| DurableError::rejected(format!("komo.nested is malformed: {e}")))?;
        docs.push(doc);
    }
    Ok(docs)
}

/// 脚本收场：退役它的子调用 document，清掉进度里挂在外层下面的子调用槽。外层结算时引擎不会替它
/// 做（document 不在外层任务的作用域里，让出之后的槽外层也管不到）。失败只记日志。
pub(super) async fn retire_nested(host: &DetachedRuntime, outer: TaskId) {
    let conversation = host.conversation();
    let retired = host
        .commit(move |tx| {
            Box::pin(async move {
                for index in 1..=MAX_CALLS {
                    let address = nested_address(outer, &nested_key(index));
                    if !tx.retire_document(&address).await? {
                        break;
                    }
                }
                let mut live = progress::load(tx, conversation).await?;
                if live.remove_nested(outer) {
                    progress::store(tx, conversation, &live).await?;
                }
                Ok(())
            })
        })
        .await;
    if let Err(error) = retired {
        tracing::warn!(task = %outer, %error, "退役脚本的子调用记录没成功");
    }
}

pub(super) async fn read_doc(
    host: &DetachedRuntime,
    outer: TaskId,
    key: &str,
) -> Result<Option<NestedDoc>, DurableError> {
    match host.find_document(&nested_address(outer, key)).await? {
        Some(record) => Ok(Some(
            serde_json::from_value::<NestedDoc>(record.value)
                .map_err(|e| DurableError::rejected(format!("komo.nested is malformed: {e}")))?,
        )),
        None => Ok(None),
    }
}

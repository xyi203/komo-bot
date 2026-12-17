//! 重启恢复：脚本不重放。外层任务（或让出后的后台脚本）被 Gateway 重启打断后，先结算名下没结果的嵌套任务，
//! 再把已执行的子调用清单写成"已中断"的正文。

use super::*;

/// "已中断"的正文：为什么中断，加已执行的子调用清单（有副作用的标 `← 对外`）。
/// 脚本不重放，所以这是模型判断"哪些已经做过"的全部依据。
pub(super) fn interruption(
    reason: &str,
    docs: &[NestedDoc],
    outward: impl Fn(&str) -> bool,
) -> String {
    let executed: Vec<Executed> = docs
        .iter()
        .enumerate()
        .map(|(position, doc)| Executed {
            key: nested_key(position + 1),
            tool: doc.name.clone(),
            args: doc.arguments.clone(),
            outcome: match &doc.result {
                None => None,
                Some(result) if result.uncertain => Some(ToolResultStatus::Uncertain),
                Some(result) if result.error.is_some() => Some(ToolResultStatus::Failed),
                Some(result) => result.status().or(Some(ToolResultStatus::Completed)),
            },
            outward: outward(&doc.name),
        })
        .collect();
    format!("脚本已中断：{reason}。\n{}", executed_list(&executed))
}

/// 这个调用会对外做事：操作者点名的对外工具，或者没有声明只读的 MCP 工具（带组名、重放策略
/// 不是 `Safe`）。bash 不算（`docs/confirm.md`）。
pub(super) fn is_outward(set: &ToolSet, name: &str) -> bool {
    set.get(name).is_some_and(|tool| {
        tool.outward() || (tool.namespace().is_some() && tool.replay() != Replay::Safe)
    })
}

/// 重启后结算外层名下没有结果的嵌套任务：还没开始的（意图都没提交）收掉，其余的等它们落下结果——
/// 子进程还活着的由它们自己的 `probe` 等到结束。前台恢复（[`interrupted`]）与让出之后的恢复
/// （[`interrupted_after_yield`]）共用，先结算、再退役记录。`cancelled` 给了就在等的时候听它：外层被
/// abort 时 run 要能停下来，abort handler 再收子调用。
pub(super) async fn settle_nested(
    host: &DetachedRuntime,
    outer: TaskId,
    cancelled: Option<&CancellationToken>,
) -> Result<(), DurableError> {
    for doc in load_docs(host, outer).await? {
        if doc.result.is_some() {
            continue;
        }
        let begun = match host.get_task(doc.task_id).await? {
            Some(record) => match &record.state {
                TaskState::Pending { checkpoint }
                | TaskState::Running { checkpoint }
                | TaskState::Waiting { checkpoint, .. } => checkpoint["phase"] != "call",
                _ => true,
            },
            None => true,
        };
        let settle = async {
            if begun {
                host.wait_for_task(doc.task_id).await.map(|_| ())
            } else {
                host.abort_task(doc.task_id).await
            }
        };
        match cancelled {
            Some(token) => tokio::select! {
                settled = settle => settled?,
                _ = token.cancelled() => return Err(DurableError::InvocationEnded(outer)),
            },
            None => settle.await?,
        }
    }
    Ok(())
}

/// 外层任务在重启后停在 `execute`：脚本不重放。结算名下的嵌套任务（[`settle_nested`]）后，把已执行的
/// 子调用清单写成"已中断"的正文。
pub(in crate::durable::harness) async fn interrupted(
    rt: &TaskRuntime,
    set: &ToolSet,
) -> Result<String, TaskError> {
    let host = rt.detached();
    let outer = rt.task_id();
    settle_nested(&host, outer, Some(&rt.cancelled())).await?;
    let docs = load_docs(&host, outer).await?;
    retire_nested(&host, outer).await;
    Ok(interruption(
        "Gateway 重启打断了它，不会自动重跑",
        &docs,
        |name| is_outward(set, name),
    ))
}

/// 让出后被 Gateway 重启打断的脚本（`docs/codemode.md` §5）：JS 没法续跑，交回已执行的子调用清单。
/// 与前台恢复同一套结算：先等或取消没结束的子调用，再退役记录，否则退役之后它们的结果无处可落。
/// 这时没有工具表，除读写文件与 bash 之外的调用一律按对外标 `← 对外`（宁可多标）。
pub async fn interrupted_after_yield(
    host: &DetachedRuntime,
    outer: TaskId,
) -> Result<String, DurableError> {
    settle_nested(host, outer, None).await?;
    let docs = load_docs(host, outer).await?;
    retire_nested(host, outer).await;
    Ok(interruption(
        "Gateway 重启打断了这段转到后台的脚本，JS 不会续跑，也不会自动重跑",
        &docs,
        |name| !matches!(name, "read" | "edit" | "bash"),
    ))
}

//! 取消：脚本还没让出就被丢掉（外层被取消、出错返回）时让它收场，名下还活着的嵌套任务一并 abort 并等它们终结。

use super::*;

/// 脚本还没让出就被丢掉（外层被取消、出错返回）：让它收场，名下的子调用一并收掉。让出、或正常
/// 结束之后解除。
pub(super) struct StopOnDrop(pub(super) Option<Arc<Script>>);

impl StopOnDrop {
    pub(super) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let Some(script) = self.0.take() else {
            return;
        };
        script.stop.cancel();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { abort_nested(&script.host, script.outer_id).await });
        }
    }
}

/// 提交被拒：几乎总是因为脚本该收场了（外层被取消、关闭、让出后被停）。那就等收场信号到，
/// 让这个调用的 future 随脚本一起被丢掉——不能把"提交被拒"当成脚本的结果发布出去。
/// 等不到的才是真的存储错误，按结果不明处理。
pub(super) async fn host_error(stop: &CancellationToken, error: DurableError) -> ToolError {
    let _ = tokio::time::timeout(CANCEL_GRACE, stop.cancelled()).await;
    if stop.is_cancelled() {
        std::future::pending::<()>().await;
    }
    uncertain(format!("codemode 的状态提交失败：{error}；停止脚本"))
}

/// 先读出外层名下所有嵌套调用的 document；若仍有 `result` 为空的在跑任务，并发 abort 并等它们终结后
/// 再重新读一次最新文档返回。正常结束（全部已有结果）时只扫一遍，不再重复 `load_docs`。
pub(super) async fn abort_and_load_docs(
    host: &DetachedRuntime,
    outer: TaskId,
) -> Result<Vec<NestedDoc>, DurableError> {
    let docs = load_docs(host, outer).await?;
    let live: Vec<TaskId> = docs
        .iter()
        .filter(|doc| doc.result.is_none())
        .map(|doc| doc.task_id)
        .collect();
    if live.is_empty() {
        return Ok(docs);
    }
    let aborts = live.into_iter().map(|id| {
        let host = host.clone();
        async move {
            if let Err(error) = host.abort_task(id).await {
                tracing::debug!(task = %id, %error, "abort 嵌套任务没成功");
            }
        }
    });
    futures_util::future::join_all(aborts).await;
    load_docs(host, outer).await
}

/// abort 外层名下所有还活着的嵌套任务并等它们终结。它们是 conversation 名下的后台任务，不随外层
/// 级联，按 document 里的任务 ID 一个个收。失败不挡路。
/// 终结那笔提交会把结果写进 document，所以 `result` 已有的不再 abort（正常结束时绝大多数都是这样）。
pub(in crate::durable::harness) async fn abort_nested(host: &DetachedRuntime, outer: TaskId) {
    let _ = abort_and_load_docs(host, outer).await;
}

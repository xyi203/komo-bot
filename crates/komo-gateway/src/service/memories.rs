//! 记忆检索和内置工具可调用的写操作。

use komo_kernel::protocol::http::{
    MemoryAddRequest, MemoryAddResponse, MemoryDetail, MemoryListQuery, MemoryListResponse,
    MemoryRevisionRequest,
};
use komo_kernel::types::ids::{MemoryId, SessionId};
use komo_kernel::types::memory::{MemoryScope, MemoryState, scope_allowed};
use komo_memory::MemoryError;

use super::durable::hooks;
use super::error::{OperationError, OperationResult};
use super::idempotency::{Idempotency, body_hash};
use super::state::GatewayState;

/// 不带查询词时一次最多列多少条。
const LIST_LIMIT: usize = 200;

pub(crate) async fn list(
    state: &GatewayState,
    query: MemoryListQuery,
) -> OperationResult<MemoryListResponse> {
    let memories = &state.memories;
    let text = query.query.clone().unwrap_or_default();
    // 带会话 = Agent 在 Run 里自己查：只给这个会话放行的作用域（§9.4「Agent 主动查」）。
    let allowed = match &query.session {
        Some(session) => Some(session_scopes(state, session).await?),
        None => None,
    };
    if let (Some(allowed), Some(scope)) = (&allowed, &query.scope)
        && !scope_allowed(allowed, scope)
    {
        return Err(OperationError::invalid(format!(
            "这个会话的 Agent 没有 {scope} 作用域的记忆权限"
        )));
    }

    if text.trim().is_empty() {
        // 库存清单。这条路不碰 embedding，所以没配向量模型也列得出来。
        let limit = query.limit.map(|n| n as usize).unwrap_or(LIST_LIMIT);
        // 已归档的默认不列（`docs/goals.md` §6）；明确问 `state = archived` 或带
        // `include_archived` 才有。要先筛再截，否则归档的占着名额、列出来的比 limit 少。
        let hide_archived = !query.include_archived && query.state.is_none();
        let mut items = memories
            .catalog()
            .list(
                query.scope.clone(),
                query.state,
                if hide_archived { usize::MAX } else { limit },
            )
            .await
            .map_err(OperationError::from)?;
        if hide_archived {
            items.retain(|item| item.state != MemoryState::Archived);
            items.truncate(limit);
        }
        if let Some(allowed) = &allowed {
            items.retain(|item| scope_allowed(allowed, &item.scope));
        }
        return Ok(MemoryListResponse {
            memories: items,
            ..MemoryListResponse::default()
        });
    }

    let mode = query.mode.unwrap_or(memories.retrieval().mode);
    let mut recall = memories.query(text, Some(mode));
    // 明确写了作用域就只查它；否则会话放行的那些（空 = 不限，但不含任何 `agent:*`，
    // `scope_allowed` 的口径）。
    recall.scopes = match (&query.scope, allowed) {
        (Some(scope), _) => vec![scope.clone()],
        (None, Some(allowed)) => allowed,
        (None, None) => Vec::new(),
    };
    if let Some(top_k) = query.limit {
        recall.top_k = top_k;
    }
    // 明确指定状态 = 明确 search：`contested` 暂停自动召回，但用户要查得到（§9.6）。
    if let Some(state) = query.state {
        recall.include_states = vec![state];
    } else if query.include_archived {
        // 默认的检索只给 active；归档的是另一个状态，要明说才带上。
        recall.include_states = vec![MemoryState::Active, MemoryState::Archived];
    }

    let result = memories.search(recall).await.map_err(memory_failure)?;
    Ok(MemoryListResponse {
        memories: result.items,
        degraded: result.degraded,
        degraded_reason: result.degraded_reason,
        mode: Some(result.mode),
        arm_scores: result.arm_scores,
    })
}

/// 这个会话的 Profile 放行哪些记忆作用域：与自动召回同一处判断（`recall_scopes`）。
/// `memory = off` 的会话不能查。
async fn session_scopes(
    state: &GatewayState,
    session: &SessionId,
) -> OperationResult<Vec<MemoryScope>> {
    let core = state.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = state.snapshot();
    let resolved = hooks::resolve(state, &*core.storage, record.current_branch, &snapshot)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    hooks::recall_scopes(&resolved).ok_or_else(|| {
        OperationError::invalid(format!(
            "这个会话的 Agent（{}）的记忆是关着的（memory = off），不能查记忆",
            resolved.agent_id
        ))
    })
}

pub(crate) async fn add(
    state: &GatewayState,
    idempotency: &Idempotency,
    request: MemoryAddRequest,
) -> OperationResult<MemoryAddResponse> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<MemoryAddResponse>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    if let Some(session) = &request.session
        && let Ok(record) = state.durable.session(session.as_str()).await
        && record.kind == komo_kernel::durable::SessionKind::Task
    {
        return Err(OperationError::invalid(format!(
            "会话 {session} 是后台任务：任务正文不是用户原话，不能替用户记；把要记的交回主会话"
        )));
    }
    // 归属指向的是操作者本人的事项：给别人用的 Agent（memory = private / off）的会话不能挂
    // （`docs/goals.md` §2，同事项接口的闸）。
    if request.belongs_to.is_some()
        && let Some(session) = &request.session
    {
        super::matters::gate(state, session).await?;
    }
    let (memory, created) = state.memories.add(&request).await.map_err(memory_failure)?;
    if state.memories.space().is_some()
        && let Err(error) = state.memories.schedule_index()
    {
        tracing::warn!(%error, memory = %memory.id, "手动记下之后补向量没提交上，先只靠关键词命中");
    }
    let response = MemoryAddResponse { memory, created };
    idempotency.remember(request.request_key.as_ref(), &hash, &response);
    Ok(response)
}

pub(crate) async fn forget(
    state: &GatewayState,
    idempotency: &Idempotency,
    memory: MemoryId,
    request: MemoryRevisionRequest,
) -> OperationResult<MemoryDetail> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<MemoryDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let item = state
        .memories
        .forget(&memory, request.expected_revision)
        .await
        .map_err(memory_failure)?;
    let detail = MemoryDetail { memory: item };
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// **`VectorUnconfigured` 是配置错误，`VectorUnavailable` 是后端错误**——两者分开报，
/// 因为处理方式不同：前者去改 config.toml，后者去看端点。两者都不是"没有相关记忆"
/// （§9.4）。
pub(crate) fn memory_failure(error: MemoryError) -> OperationError {
    match error {
        MemoryError::Disabled => OperationError::config_invalid(
            "`[memory] enabled = false`：这台 Gateway 没有开启自动记忆",
            vec![komo_kernel::protocol::config::KeyPath::new(
                "memory.enabled",
            )],
        ),
        MemoryError::VectorUnconfigured => OperationError::config_invalid(
            "检索模式要向量，但没有配置 `memory.embedding` alias：要么补上，要么把 \
             memory.retrieval.mode 明确设成 \"keyword\"",
            vec![komo_kernel::protocol::config::KeyPath::new(
                "memory.embedding",
            )],
        ),
        MemoryError::VectorUnavailable(reason) => OperationError::new(
            komo_kernel::protocol::http::ErrorCode::MemoryUnavailable,
            reason,
        ),
        MemoryError::Invalid(message) => OperationError::invalid(message),
        MemoryError::Repo(error) => OperationError::from(error),
        MemoryError::Store(error) => OperationError::from(error),
        other => OperationError::from(komo_kernel::traits::GatewayError::Internal(
            other.to_string(),
        )),
    }
}

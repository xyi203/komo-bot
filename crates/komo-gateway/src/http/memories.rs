//! `/v1/memories` 与 `/v1/memory-index`（§13.1、§9）。
//!
//! 「confirm / forget 都返回**整条**记忆而不是一个 `{ok:true}`：它们带着预期 revision
//! 来，回去的那条才说得清现在是第几版。」
//!
//! `GET /v1/memories` 有**两种问法**，答法不同，这不是一个可以合并的分支：
//!
//! - 带 `query` = 检索。走 [`MemoryManager::search`]，降级如实报，`vector` 模式不通就是
//!   `VectorUnavailable` 而不是空集（§9.4）。响应带模式与逐条的两臂分数（`arm_scores`），
//!   拿它对照 `min_keyword_score` / `min_similarity` 校准门槛。
//! - 不带 `query` = 列库存。走目录，按作用域 / 状态筛。一个空查询在检索里应当返回空
//!   （§9.4「没有足够相关内容时返回空」），而 `komo memory list` 要的显然不是空。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{
    ConsolidateGroupStatus, ConsolidateOutcome, MemoryAddRequest, MemoryAddResponse,
    MemoryClassifyRequest, MemoryConsolidateRequest, MemoryConsolidateResponse, MemoryDetail,
    MemoryIndexStatus, MemoryListQuery, MemoryListResponse, MemoryRevisionRequest,
    MemorySweepRequest, MemorySweepResponse, ProviderMemory, ProviderMemoryList,
    ProviderMemoryQuery, RebuildIndexRequest, RebuildIndexResponse,
};
use komo_kernel::types::ids::MemoryId;
use komo_memory::BelongsChange;
use komo_memory::provider::ProviderMode;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use super::idempotency::body_hash;
use crate::service::matters;
use crate::service::memories::{self, memory_failure};

/// `GET /v1/memories`：按作用域、状态和查询条件列出。
pub async fn list(
    State(api): State<Api>,
    Query(query): Query<MemoryListQuery>,
) -> ApiResult<Json<MemoryListResponse>> {
    Ok(Json(memories::list(&api.state, query).await?))
}

/// 外部提供方清单一页默认几条、最多几条。
const PROVIDER_PAGE: u32 = 50;
const PROVIDER_PAGE_MAX: u32 = 200;

/// `GET /v1/memory-provider`：外部记忆提供方存着的条目（`docs/memory.md` 附录 G.9），记忆页只读展示。没装提供方
/// 回一个空的；提供方问不通也是 200，原因写在 `error`，不拖累内置记忆那几组。
pub async fn provider(
    State(api): State<Api>,
    Query(query): Query<ProviderMemoryQuery>,
) -> ApiResult<Json<ProviderMemoryList>> {
    let limit = query.limit.unwrap_or(PROVIDER_PAGE).min(PROVIDER_PAGE_MAX);
    let Some(listing) = api
        .state
        .memories
        .provider_list(
            query.query.as_deref().unwrap_or_default(),
            limit,
            query.offset.unwrap_or(0),
        )
        .await
    else {
        return Ok(Json(ProviderMemoryList::default()));
    };
    let mut out = ProviderMemoryList {
        provider: Some(listing.provider),
        primary: listing.mode == ProviderMode::Primary,
        ..ProviderMemoryList::default()
    };
    match listing.page {
        Ok(page) => {
            out.total = page.total;
            out.items = page
                .items
                .into_iter()
                .map(|item| ProviderMemory {
                    id: item.id,
                    text: item.text,
                    kind: item.kind,
                    scope: item.scope,
                    at: item.at,
                })
                .collect();
        }
        Err(error) => out.error = Some(error.to_string()),
    }
    Ok(Json(out))
}

/// `GET /v1/memories/{id}`
pub async fn show(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<MemoryDetail>> {
    let memory = MemoryId::from_raw(id);
    api.state
        .memory
        .get(&memory)
        .await?
        .map(|item| Json(MemoryDetail { memory: item }))
        .ok_or_else(|| ApiFailure::not_found(format!("记忆 {memory}")))
}

/// `POST /v1/memories/{id}/confirm`：操作者确认指定 revision。
///
/// **这条路是"受信任的操作者交互"那一侧**（§9.6）：`require_loopback` 与 bearer 在
/// 路由层已经判过。这不是对 Agent 的硬边界——bash 子进程读得到发现文件里的令牌（§7
/// 没有 Policy）；Agent 不替用户确认靠的是系统提示与 §9.6 的约定。
pub async fn confirm(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MemoryRevisionRequest>,
) -> ApiResult<Json<MemoryDetail>> {
    let memory = MemoryId::from_raw(id);
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup::<MemoryDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let item = api
        .state
        .memories
        .confirm(&memory, request.expected_revision)
        .await
        .map_err(memory_failure)?;
    let detail = MemoryDetail { memory: item };
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &detail);
    Ok(Json(detail))
}

/// `POST /v1/memories`：新增记忆。
pub async fn add(
    State(api): State<Api>,
    Json(request): Json<MemoryAddRequest>,
) -> ApiResult<Json<MemoryAddResponse>> {
    Ok(Json(
        memories::add(&api.state, &api.idempotency, request).await?,
    ))
}

/// `POST /v1/memories/{id}/classify`：操作者给指定 revision 定使用方式与条件（§9.3「存量
/// 分类」）。与 confirm 同属操作者动作，边界同样靠系统提示与约定，不是硬边界（§9.6）。
/// 改了条件就改了索引输入：像 restore 一样提交一次索引补齐。
pub async fn classify(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MemoryClassifyRequest>,
) -> ApiResult<Json<MemoryDetail>> {
    let memory = MemoryId::from_raw(id);
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup::<MemoryDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let belongs = match (&request.belongs_to, request.clear_belongs_to) {
        (Some(_), true) => {
            return Err(ApiFailure::invalid(
                "belongs_to 与 clear_belongs_to 只能给一个：`--for` 要么是事项 ID，要么是 none",
            ));
        }
        (Some(matter), false) => BelongsChange::Set(matter.clone()),
        (None, true) => BelongsChange::Clear,
        (None, false) => BelongsChange::Keep,
    };
    if belongs != BelongsChange::Keep
        && let Some(session) = &request.session
    {
        matters::gate(&api.state, session).await?;
    }
    let item = api
        .state
        .memories
        .classify(
            &memory,
            request.expected_revision,
            request.application,
            request.applies_when.as_deref(),
            belongs,
        )
        .await
        .map_err(memory_failure)?;
    if api.state.memories.space().is_some()
        && let Err(error) = api.state.memories.schedule_index()
    {
        tracing::warn!(%error, memory = %memory, "分类之后补向量没提交上，先只靠关键词命中");
    }
    let detail = MemoryDetail { memory: item };
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &detail);
    Ok(Json(detail))
}

/// `POST /v1/memories/{id}/forget`：停用指定 revision 并失效索引。
pub async fn forget(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MemoryRevisionRequest>,
) -> ApiResult<Json<MemoryDetail>> {
    Ok(Json(
        memories::forget(
            &api.state,
            &api.idempotency,
            MemoryId::from_raw(id),
            request,
        )
        .await?,
    ))
}

/// `POST /v1/memories/{id}/restore`：撤回一次遗忘或争议，回到 active。
///
/// 向量在 forget 时删了：恢复之后顺手提交一次索引补齐，它只补缺的那些。没配向量就
/// 不提交——关键词索引已经由 `put` 重写，恢复本身不依赖它。
pub async fn restore(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MemoryRevisionRequest>,
) -> ApiResult<Json<MemoryDetail>> {
    let memory = MemoryId::from_raw(id);
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup::<MemoryDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let item = api
        .state
        .memories
        .restore(&memory, request.expected_revision)
        .await
        .map_err(memory_failure)?;
    if api.state.memories.space().is_some()
        && let Err(error) = api.state.memories.schedule_index()
    {
        tracing::warn!(%error, memory = %memory, "恢复之后补向量没提交上，先只靠关键词命中");
    }
    let detail = MemoryDetail { memory: item };
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &detail);
    Ok(Json(detail))
}

/// `POST /v1/memory-sweep`：按规则遗忘；`apply = false` 只预演。
///
/// 不走幂等键：预演本来就无副作用，应用一次之后再来一次，第二次自然什么都找不到。
pub async fn sweep(
    State(api): State<Api>,
    Json(request): Json<MemorySweepRequest>,
) -> ApiResult<Json<MemorySweepResponse>> {
    Ok(Json(
        api.state
            .memories
            .sweep(&request)
            .await
            .map_err(memory_failure)?,
    ))
}

/// `POST /v1/memory-consolidate`：离线整理（§9.8）；`apply = false` 只预演。
///
/// 不走幂等键：预演无副作用，执行每组一个事务，重来一次只会看到上次盖过游标的组被跳过。
/// 执行写过东西之后发一次索引补齐信号（§9.5）。
pub async fn consolidate(
    State(api): State<Api>,
    Json(request): Json<MemoryConsolidateRequest>,
) -> ApiResult<Json<MemoryConsolidateResponse>> {
    let response = api
        .state
        .memories
        .consolidate(&request)
        .await
        .map_err(memory_failure)?;
    let wrote = response.applied
        && response.groups.iter().any(|group| {
            group.status == ConsolidateGroupStatus::Judged
                && group
                    .actions
                    .iter()
                    .any(|entry| entry.outcome != ConsolidateOutcome::Skipped)
        });
    if wrote
        && api.state.memories.space().is_some()
        && let Err(error) = api.state.memories.schedule_index()
    {
        tracing::warn!(%error, "离线整理之后补向量没提交上，先只靠关键词命中");
    }
    Ok(Json(response))
}

/// `GET /v1/memory-index`：当前空间、进度、覆盖率和错误。
///
/// 配置换了向量模型时 `errors` 里会多一条"指纹对不上，需要一次重建"——**热重载不偷偷
/// 重建**（§9.5、§13.3），它只说出来。
pub async fn index(State(api): State<Api>) -> ApiResult<Json<MemoryIndexStatus>> {
    Ok(Json(
        api.state
            .memories
            .index_status()
            .await
            .map_err(memory_failure)?,
    ))
}

/// `POST /v1/memory-index/rebuild`：幂等提交重建任务。
///
/// 真的起一个后台 [`IndexBuilder`]，进度由 `GET /v1/memory-index` 查。同一个代次已经在
/// 跑时返回 `accepted = false` 并给回**同一个**代次号（§13.1 的幂等提交）。
pub async fn rebuild(
    State(api): State<Api>,
    Json(request): Json<RebuildIndexRequest>,
) -> ApiResult<Json<RebuildIndexResponse>> {
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup::<RebuildIndexResponse>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let (generation, accepted) = api
        .state
        .memories
        .request_rebuild()
        .map_err(memory_failure)?;
    let response = RebuildIndexResponse {
        generation,
        accepted,
    };
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &response);
    Ok(Json(response))
}

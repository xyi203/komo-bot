use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use komo_config::LookAroundPatch;
use komo_kernel::protocol::http::{
    CommandReply, ErrorCode, LookAroundSetRequest, SuggestionActReply, SuggestionAddRequest,
    SuggestionListQuery, SuggestionListResponse,
};
use komo_kernel::traits::SuggestionAddOutcome;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::suggestion::SuggestionStatus;
use komo_matters::looks_like_secret;
use komo_runtime::durable::harness::Harness;

use super::orchestrate::resolve_caller;
use super::sessions::flag;
use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::service::durable::sessions::SessionError;
use crate::service::durable::submit::InputRequest;
use crate::service::look_around::{
    MAX_SUGGESTIONS_PER_RUN, is_look_around_source, look_around_job_id,
};

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/look-around", put(set))
        .route("/v1/suggestions", get(list).post(add))
        .route("/v1/suggestions/{id}/accept", post(accept))
        .route("/v1/suggestions/{id}/dismiss", post(dismiss))
}

async fn set(
    State(api): State<Api>,
    Json(request): Json<LookAroundSetRequest>,
) -> ApiResult<Json<CommandReply>> {
    let snapshot = api.state.snapshot();
    let agent_id = request
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| snapshot.agent.default_agent.clone());
    if snapshot.agent.get(&agent_id).is_none() {
        return Err(ApiFailure::not_found(format!("Agent `{agent_id}`")));
    }

    let patch = LookAroundPatch {
        enabled: request.enabled,
        every: request.every,
        weekdays_only: request.weekdays_only,
        focus: request.focus,
    };
    crate::http::config::write_config(&api, None, |config, _| {
        komo_config::set_look_around(config, &agent_id, &patch).map(|next| (Some(next), None))
    })
    .await?;

    let updated = api
        .state
        .snapshot()
        .agent
        .get(&agent_id)
        .map(|profile| profile.look_around.clone())
        .unwrap_or_default();
    let status = if updated.enabled {
        "已开启"
    } else {
        "已关闭"
    };
    let days = if updated.weekdays_only {
        "仅工作日"
    } else {
        "每天"
    };
    let focus = updated
        .focus
        .as_deref()
        .map(|f| format!(" · focus={f}"))
        .unwrap_or_default();
    let job_id = look_around_job_id(&agent_id).to_string();
    Ok(Json(CommandReply {
        text: format!(
            "{agent_id} 的主动看看{status}（{}，{days}{focus}）",
            updated.every.as_str()
        ),
        handle: Some(job_id),
    }))
}

fn non_empty(what: &str, raw: &str, max: usize) -> ApiResult<String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(ApiFailure::invalid(format!("{what}是空的")));
    }
    let chars = text.chars().count();
    if chars > max {
        return Err(ApiFailure::invalid(format!(
            "{what} {chars} 字，超过 {max}：写短一点"
        )));
    }
    if looks_like_secret(text) {
        return Err(ApiFailure::invalid(format!(
            "{what}里像是有密钥或令牌，不记：去掉后再写"
        )));
    }
    Ok(text.to_owned())
}

async fn add(
    State(api): State<Api>,
    Json(request): Json<SuggestionAddRequest>,
) -> ApiResult<Json<CommandReply>> {
    let core = api.state.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    let session = core.session(request.caller.session.as_str()).await?;
    if !session.source.as_deref().is_some_and(is_look_around_source) {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "komo suggest add 只能在「主动看看」的 Run 里调用",
        ));
    }
    let live = Harness::live(&*core.storage, caller.who.conversation)
        .await
        .map_err(SessionError::from)?;
    if live.run.and_then(|run| run.inputs.first().copied()) != Some(caller.who.run) {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "调用方 Run 已结束：komo suggest add 只能在正在跑的「主动看看」Run 里调用",
        ));
    }

    let title = non_empty("标题", &request.title, 120)?;
    let why = non_empty("原因", &request.why, 400)?;
    let ask = non_empty("请求语", &request.ask, 1000)?;
    let link = request
        .link
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let item = request
        .item
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let agent = session
        .agent
        .clone()
        .unwrap_or_else(|| api.state.snapshot().agent.default_agent.clone());

    let outcome = api
        .state
        .suggestions
        .add(
            request.request_key.as_str(),
            &agent,
            request.caller.run.as_str(),
            &title,
            &why,
            &ask,
            link,
            item,
            MAX_SUGGESTIONS_PER_RUN,
            api.state.clock.now(),
        )
        .await
        .map_err(ApiFailure::from)?;

    match outcome {
        SuggestionAddOutcome::Created(s) | SuggestionAddOutcome::Deduplicated(s) => {
            Ok(Json(CommandReply {
                text: format!("已提建议 #{}「{}」", s.handle, s.title),
                handle: Some(s.handle),
            }))
        }
        SuggestionAddOutcome::RunLimitReached { count } => Err(ApiFailure::new(
            ErrorCode::Conflict,
            format!("这一次主动看看最多提 {MAX_SUGGESTIONS_PER_RUN} 条建议（已经提了 {count} 条）"),
        )),
    }
}

async fn list(
    State(api): State<Api>,
    uri: axum::http::Uri,
    Query(query): Query<SuggestionListQuery>,
) -> ApiResult<Json<SuggestionListResponse>> {
    let all = query.all || flag(uri.query().unwrap_or_default(), "all");
    let agent = query
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let suggestions = api
        .state
        .suggestions
        .list(agent, all)
        .await
        .map_err(ApiFailure::from)?;
    Ok(Json(SuggestionListResponse { suggestions }))
}

async fn accept(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SuggestionActReply>> {
    let existing = api
        .state
        .suggestions
        .get(&id)
        .await
        .map_err(ApiFailure::from)?
        .ok_or_else(|| ApiFailure::not_found(format!("建议 {id}")))?;
    let suggestion = api
        .state
        .suggestions
        .decide(
            &existing.id,
            SuggestionStatus::Accepted,
            api.state.clock.now(),
        )
        .await
        .map_err(ApiFailure::from)?;

    let core = api.state.core()?;
    let (main, _) = core.main_session(&suggestion.agent).await?;
    crate::service::durable::background::watch::ensure(&api.state, &main.id);
    let accepted = core
        .submit_input(
            &main.id,
            InputRequest::new(suggestion.ask.clone())
                .request_id(format!("suggestion-accept:{}", suggestion.id)),
        )
        .await?;

    Ok(Json(SuggestionActReply {
        text: format!("已采纳 #{}，已送进主会话", suggestion.handle),
        suggestion,
        session: Some(SessionId::from_raw(main.id)),
        run: Some(RunId::from_raw(accepted.run.as_str())),
    }))
}

async fn dismiss(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SuggestionActReply>> {
    let suggestion = api
        .state
        .suggestions
        .decide(&id, SuggestionStatus::Dismissed, api.state.clock.now())
        .await
        .map_err(ApiFailure::from)?;
    Ok(Json(SuggestionActReply {
        text: format!("已忽略 #{}，以后不再提类似建议", suggestion.handle),
        suggestion,
        session: None,
        run: None,
    }))
}

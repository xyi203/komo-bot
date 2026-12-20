use crate::secrets::looks_like_secret;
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
use komo_runtime::durable::harness::Harness;

use super::sessions::flag;
use crate::app::worker::resolve_caller;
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
    crate::service::bot_messages::refuse_if_bot_turn(
        &api.state,
        request.caller.as_ref(),
        "改主动看看的设置",
    )
    .await?;
    let snapshot = api.state.snapshot();
    let profile = match request
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(wanted) => snapshot
            .agent
            .resolve_ref(wanted)
            .map_err(|err| match err {
                komo_kernel::types::agent::ResolveBotError::NotFound { .. } => {
                    ApiFailure::not_found(err.to_string())
                }
                _ => ApiFailure::invalid(err.to_string()),
            })?
            .clone(),
        None => snapshot.agent.default_profile().clone(),
    };
    let agent_id = profile.id.clone();

    let patch = LookAroundPatch {
        enabled: request.enabled,
        every: request.every,
        weekdays_only: request.weekdays_only,
        focus: request.focus,
    };
    crate::http::config::run_bot_edit(&api, |_, snap| {
        let current = snap
            .agent
            .get(&agent_id)
            .ok_or_else(|| komo_config::EditError::NotFound(format!("bot `{agent_id}`")))?;
        let path = komo_config::bot_toml_path(&snap.start_only.data_dir, current);
        komo_config::edit_bot_toml_file(&path, |text| {
            komo_config::set_bot_look_around_text(text, &patch)
        })
    })
    .await?;

    let updated_profile = api
        .state
        .snapshot()
        .agent
        .get(&agent_id)
        .cloned()
        .unwrap_or(profile);
    let updated = updated_profile.look_around;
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
            "{} 的主动看看{status}（{}，{days}{focus}）",
            updated_profile.name,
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
        .unwrap_or_else(|| api.state.snapshot().agent.default_bot.clone());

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
    let snapshot = api.state.snapshot();
    let agent = match query
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(wanted) => Some(
            snapshot
                .agent
                .resolve_ref(wanted)
                .map_err(|err| ApiFailure::invalid(err.to_string()))?
                .id
                .clone(),
        ),
        None => None,
    };
    let suggestions = api
        .state
        .suggestions
        .list(agent.as_deref(), all)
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
    crate::service::durable::background::watch::ensure(&api.state.app, &main.id);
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

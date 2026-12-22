//! bot 之间发消息（`komo bot send|reply|inbox|list`，`docs/redesign-bots.md` §3）与用户换事项负责人（§4）。
//! 业务在 `app::bot::bot_messages`；这里只做解析与回话。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    BotMessagesResponse, BotPeersResponse, BotReplyRequest, BotSendRequest, CallerIdentity,
    CommandReply, ErrorCode, ItemAssignRequest,
};
use komo_kernel::types::ids::{RunId, SessionId};
use serde::Deserialize;

use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use komo_app::bot::bot_messages::{self, Sent};

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/bot-messages", get(inbox).post(send))
        .route("/v1/bot-messages/{id}/reply", post(reply))
        .route("/v1/bot-peers", get(peers))
        .route("/v1/bots/{id}/messages", get(of_bot))
        .route("/v1/matters/{id}/assignee", post(assign))
}

/// CLI 在 Run 里带的身份（查询参数）。
#[derive(Debug, Default, Deserialize)]
struct WhoQuery {
    #[serde(default)]
    session: Option<SessionId>,
    #[serde(default)]
    run: Option<RunId>,
    #[serde(default)]
    limit: Option<usize>,
}

impl WhoQuery {
    fn identity(&self) -> Option<CallerIdentity> {
        match (&self.session, &self.run) {
            (Some(session), Some(run)) => Some(CallerIdentity {
                session: session.clone(),
                run: run.clone(),
                call: None,
            }),
            _ => None,
        }
    }
}

fn answer(sent: Result<Sent, String>, verb: &str) -> ApiResult<CommandReply> {
    match sent {
        Err(text) => Err(ApiFailure::new(ErrorCode::Denied, text)),
        Ok(sent) => {
            let view = &sent.view;
            let what = match &view.subject {
                Some(subject) => subject.clone(),
                None => view.body.chars().take(40).collect(),
            };
            let again = if sent.repeated {
                "（之前已经发过）"
            } else {
                ""
            };
            Ok(CommandReply {
                text: format!(
                    "{verb} {}（{}）：{what}{again}",
                    view.to_name,
                    view.kind.label()
                ),
                handle: Some(view.id.clone()),
            })
        }
    }
}

/// `POST /v1/bot-messages`：`komo bot send`。
async fn send(
    State(api): State<Api>,
    Json(request): Json<BotSendRequest>,
) -> ApiResult<Json<CommandReply>> {
    let sent = bot_messages::send(api.state.bots(), request).await?;
    Ok(Json(answer(sent, "已发给")?))
}

/// `POST /v1/bot-messages/{id}/reply`：`komo bot reply`。
async fn reply(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<BotReplyRequest>,
) -> ApiResult<Json<CommandReply>> {
    let sent = bot_messages::reply(
        api.state.bots(),
        &request.caller,
        request.request_key.to_string(),
        &id,
        request.body,
    )
    .await?;
    Ok(Json(answer(sent, "已答复")?))
}

/// `GET /v1/bot-messages?session=&run=`：`komo bot inbox`，调用方这个 bot 的往来，新的在前。
async fn inbox(
    State(api): State<Api>,
    Query(query): Query<WhoQuery>,
) -> ApiResult<Json<BotMessagesResponse>> {
    let identity = query.identity().ok_or_else(|| {
        ApiFailure::invalid(
            "komo bot inbox 只能在 komo 起的那一轮的 shell 里跑（要有 KOMO_SESSION / KOMO_RUN）",
        )
    })?;
    let bot = bot_messages::bot_of_caller(api.state.bots(), &identity).await?;
    let messages =
        bot_messages::of_bot(api.state.bots(), &bot, query.limit.unwrap_or(20).min(200)).await?;
    Ok(Json(BotMessagesResponse { messages }))
}

/// `GET /v1/bot-peers`：`komo bot list`。在 Run 里调时标出自己。
async fn peers(
    State(api): State<Api>,
    Query(query): Query<WhoQuery>,
) -> ApiResult<Json<BotPeersResponse>> {
    let me = match query.identity() {
        Some(identity) => Some(bot_messages::bot_of_caller(api.state.bots(), &identity).await?),
        None => None,
    };
    Ok(Json(BotPeersResponse {
        bots: bot_messages::peers(api.state.bots(), me.as_deref()),
    }))
}

/// `GET /v1/bots/{id}/messages`：bot 面板的「最近往来」。
async fn of_bot(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<WhoQuery>,
) -> ApiResult<Json<BotMessagesResponse>> {
    let messages =
        bot_messages::of_bot(api.state.bots(), &id, query.limit.unwrap_or(30).min(200)).await?;
    Ok(Json(BotMessagesResponse { messages }))
}

/// `POST /v1/matters/{id}/assignee`：事项详情的「负责人」菜单（用户做的，不收 Run 身份）。
async fn assign(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ItemAssignRequest>,
) -> ApiResult<StatusCode> {
    bot_messages::assign(api.state.bots(), &id, &request.assignee, request.note).await?;
    Ok(StatusCode::NO_CONTENT)
}

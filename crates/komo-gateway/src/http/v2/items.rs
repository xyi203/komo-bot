//! Item 的评论、提问与答复（`komo item note|ask|answer`，`docs/lean.md` §7.2、§7.3、§7.6）。
//!
//! 评论日志存在 `durable.db` 的 document 里（`komo_runtime` 的 `orchestration::item`）：答复写评论与
//! 唤醒提问的会话要同一次提交。这里做校验、解析调用方、给出带下一步的报错。
//!
//! - `note`：操作者（网页、终端）与 Run 里的模型都能写。
//! - `ask`：只能在 Run 里问（答复唤醒这个会话）；选项 2–5 个、推荐项是其一、同一个 Item 同时只有一个未答的问题。
//! - `answer`：只有人这一侧能调；带着 `session` / `run`（Run 里）一律拒绝。这只防误用，不是安全边界
//!   （脚本里的 shell 可以去掉环境变量，`docs/lean.md` 目标一节第 3 条）。

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::http::{
    CallerIdentity, ErrorCode, MatterAnswerRequest, MatterAskRequest, MatterNoteReply,
    MatterNoteRequest,
};
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::ids::MatterId;
use komo_kernel::types::matter::MatterKind;
use komo_matters::looks_like_secret;
use komo_runtime::durable::harness::Ask;

use super::orchestrate::resolve_caller;
use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::service::durable::sessions::SessionError;
use crate::service::matters::{failure, gate};

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/matters/{id}/note", post(note))
        .route("/v1/matters/{id}/ask", post(ask))
        .route("/v1/matters/{id}/answer", post(answer))
}

const MAX_NOTE_CHARS: usize = 2000;
const MAX_QUESTION_CHARS: usize = 200;
const MAX_OPTION_CHARS: usize = 120;
const MAX_ANSWER_CHARS: usize = 500;

fn text(what: &str, raw: &str, max: usize) -> ApiResult<String> {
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
            "{what}里像是有密钥、令牌或密码，不记：去掉后再写"
        )));
    }
    Ok(text.to_owned())
}

async fn author_of(api: &Api, session: &komo_kernel::types::ids::SessionId) -> ApiResult<String> {
    let record = api.state.core()?.session(session.as_str()).await?;
    Ok(if record.kind == SessionKind::Task {
        format!("task:{}", short_handle(record.root_conversation.get()))
    } else {
        format!("agent:{session}")
    })
}

/// `session` 与 `run` 要么都给（Run 里），要么都不给（操作者）。
fn run_identity(
    session: &Option<komo_kernel::types::ids::SessionId>,
    run: &Option<komo_kernel::types::ids::RunId>,
) -> ApiResult<Option<CallerIdentity>> {
    match (session, run) {
        (None, None) => Ok(None),
        (Some(session), Some(run)) => Ok(Some(CallerIdentity {
            session: session.clone(),
            run: run.clone(),
            call: None,
        })),
        _ => Err(ApiFailure::invalid(
            "session 与 run 要么都给（Agent 在 Run 里写），要么都不给（操作者自己写）",
        )),
    }
}

/// `POST /v1/matters/{id}/note`
async fn note(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MatterNoteRequest>,
) -> ApiResult<Json<MatterNoteReply>> {
    let id = MatterId::from_raw(id);
    api.state.matters.get(&id).await.map_err(failure)?;
    let body = text("备注", &request.body, MAX_NOTE_CHARS)?;
    let author = match run_identity(&request.session, &request.run)? {
        Some(who) => {
            gate(&api.state, &who.session).await?;
            author_of(&api, &who.session).await?
        }
        None => "operator".to_owned(),
    };
    let core = api.state.core()?;
    let note = core
        .harness
        .item_note(
            &core.engine,
            id.as_str(),
            author,
            body,
            request.request_key.map(|key| key.as_str().to_owned()),
        )
        .await
        .map_err(SessionError::from)?;
    Ok(Json(MatterNoteReply {
        text: format!("已记 #{}", note.id),
        note,
    }))
}

/// `POST /v1/matters/{id}/ask`
async fn ask(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MatterAskRequest>,
) -> ApiResult<Json<MatterNoteReply>> {
    let id = MatterId::from_raw(id);
    let Some(identity) = run_identity(&request.session, &request.run)? else {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "item ask 是模型向主人提问，只能在 komo 起的那一轮的 shell 里跑（要有 KOMO_SESSION / KOMO_RUN）；\
             你就是主人的话，直接 komo item note 记一条",
        ));
    };
    gate(&api.state, &identity.session).await?;
    let matter = api.state.matters.get(&id).await.map_err(failure)?;
    if matter.kind != MatterKind::Goal || matter.state.is_closed() {
        return Err(ApiFailure::new(
            ErrorCode::Conflict,
            format!(
                "{id} 现在是 {}，不再追踪：问不了。需要的话先 komo item reopen {id}",
                matter.state
            ),
        ));
    }
    let question = text("问题", &request.question, MAX_QUESTION_CHARS)?;
    if question.contains('\n') {
        return Err(ApiFailure::invalid("问题写成一行"));
    }
    let options = request
        .options
        .iter()
        .map(|option| text("选项", option, MAX_OPTION_CHARS))
        .collect::<ApiResult<Vec<_>>>()?;
    if !(2..=5).contains(&options.len()) {
        return Err(ApiFailure::invalid(format!(
            "选项要 2–5 个，收到 {} 个：--option \"A. …\" --option \"B. …\"",
            options.len()
        )));
    }
    let recommend = match request.recommend.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(pick) => {
            let Some(found) = options.iter().find(|option| option.as_str() == pick) else {
                return Err(ApiFailure::invalid(format!(
                    "--recommend 要写某个选项的原文（和 --option 一字不差）：{}",
                    options.join(" / ")
                )));
            };
            Some(found.clone())
        }
    };
    let caller = resolve_caller(api.state.core()?, &identity).await?;
    let author = author_of(&api, &identity.session).await?;
    let key = request
        .request_key
        .as_ref()
        .map(|key| key.as_str().to_owned())
        .ok_or_else(|| ApiFailure::invalid("缺请求键"))?;
    let core = api.state.core()?;
    let replace = request
        .replace
        .as_deref()
        .map(|handle| handle.trim().trim_start_matches('#').to_owned());
    let asked = core
        .harness
        .item_ask(
            &core.engine,
            &caller.who,
            id.as_str(),
            Ask {
                author,
                session: identity.session.clone(),
                question,
                options,
                recommend,
                replace,
            },
            key,
        )
        .await
        .map_err(SessionError::from)?;
    match asked {
        Ok(note) => Ok(Json(MatterNoteReply {
            text: format!(
                "已问主人 #{}（{id}）。答复会唤醒你，这一轮可以结束。",
                note.id
            ),
            note,
        })),
        Err(reason) => Err(ApiFailure::new(ErrorCode::Conflict, reason)),
    }
}

/// `POST /v1/matters/{id}/answer`
async fn answer(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<MatterAnswerRequest>,
) -> ApiResult<Json<MatterNoteReply>> {
    if request.session.is_some() || request.run.is_some() {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "答复只能由主人给出：在网页上点选，或在终端里 komo item answer（不是在 komo 起的那一轮里）",
        ));
    }
    let id = MatterId::from_raw(id);
    let matter = api.state.matters.get(&id).await.map_err(failure)?;
    let answer = text("答复", &request.answer, MAX_ANSWER_CHARS)?;
    let core = api.state.core()?;
    let answered = core
        .harness
        .item_answer(
            &core.engine,
            id.as_str(),
            format!("{id}「{}」", matter.title),
            &request.question,
            answer,
            request.request_key.map(|key| key.as_str().to_owned()),
        )
        .await
        .map_err(SessionError::from)?;
    match answered {
        Ok(done) => {
            let tail = if done.repeated {
                "（之前已经答过，没有再唤醒）"
            } else if done.woke {
                "已唤醒提问的会话。"
            } else {
                "提问的会话已经不在了，答复只记在 Item 上。"
            };
            Ok(Json(MatterNoteReply {
                text: format!("已答复 #{}。{tail}", done.question.id),
                note: done.note,
            }))
        }
        Err(reason) => Err(ApiFailure::new(ErrorCode::Conflict, reason)),
    }
}

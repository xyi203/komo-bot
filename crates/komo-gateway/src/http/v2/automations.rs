//! `/v1/automations`（`docs/lean.md` §2.2）：HTTP 路由适配层，产品逻辑在 `komo_app::automation`。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    AutomationCreateRequest, AutomationDetail, AutomationListQuery, AutomationListResponse,
    AutomationRunsResponse, AutomationSummary, CommandReply, EnabledRequest, TidyUpSetRequest,
};
use komo_kernel::types::ids::{RunId, SessionId};

use crate::http::Api;
use crate::http::error::ApiResult;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/automations", get(list).post(create))
        .route("/v1/tidy-up", post(tidy_up_set))
        .route(
            "/v1/automations/{id}",
            get(show).put(set_enabled).delete(remove),
        )
        .route("/v1/automations/{id}/run", post(run))
        .route("/v1/automations/{id}/runs", get(runs))
}

async fn list(
    State(api): State<Api>,
    Query(query): Query<AutomationListQuery>,
) -> ApiResult<Json<AutomationListResponse>> {
    Ok(Json(api.state.app.automations().list(query.all).await?))
}

async fn tidy_up_set(
    State(api): State<Api>,
    Json(request): Json<TidyUpSetRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        api.state.app.automations().set_tidy_up(request).await?,
    ))
}

async fn create(
    State(api): State<Api>,
    Json(request): Json<AutomationCreateRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.automations().create(request).await?))
}

async fn show(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<AutomationDetail>> {
    Ok(Json(api.state.app.automations().show(&id).await?))
}

async fn set_enabled(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<EnabledRequest>,
) -> ApiResult<Json<AutomationSummary>> {
    let automations = api.state.app.automations();
    Ok(Json(automations.set_enabled(&id, request.enabled).await?))
}

/// `DELETE /v1/automations/{id}` 的调用方：在 Run 里的命令带自己的会话与 Run（query 里）。
#[derive(serde::Deserialize, Default)]
struct ActQuery {
    session: Option<SessionId>,
    run: Option<RunId>,
}

async fn remove(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(act): Query<ActQuery>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        api.state
            .app
            .automations()
            .remove(&id, act.session.as_ref(), act.run.as_ref())
            .await?,
    ))
}

async fn run(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.automations().run(&id).await?))
}

async fn runs(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<AutomationRunsResponse>> {
    Ok(Json(api.state.app.automations().runs(&id).await?))
}

#[cfg(test)]
mod tests {
    /// 跨重启（全新 Gateway 实例、空内存幂等缓存）重复提交同一 request_key 返回同一条 Automation，
    /// 不产生重复记录；同一键换内容返回 409。覆盖周期与条件等待两类。
    #[tokio::test]
    async fn recurring_and_precheck_creation_is_idempotent_across_gateway_restart() {
        use crate::service::test_support::harness::{FakeLlm, GatewayBuilder, config_toml};

        let mut gateway = GatewayBuilder::new(&config_toml(""))
            .fake_llm(FakeLlm::new(vec![]))
            .start()
            .await;

        let recurring = serde_json::json!({
            "request_key": "auto-req-recurring-1",
            "every": "1h",
            "title": "每小时巡检",
            "prompt": "检查线上 5xx"
        });
        let (status, body) = gateway
            .post_json("/v1/automations", recurring.clone())
            .await;
        assert_eq!(status, 200, "{body}");
        let first_id = body["handle"].as_str().unwrap().to_owned();

        let precheck = serde_json::json!({
            "request_key": "auto-req-precheck-1",
            "every": "5m",
            "title": "等 CI 通过",
            "prompt": "汇报 CI 结果",
            "precheck": "true",
            "once": true
        });
        let (status, body) = gateway.post_json("/v1/automations", precheck.clone()).await;
        assert_eq!(status, 200, "{body}");
        let first_precheck_id = body["handle"].as_str().unwrap().to_owned();

        // 重启 Gateway：全新的进程内 Idempotency 缓存，同一个 aux.db。
        gateway.restart_with(&config_toml("")).await;

        let (status, body) = gateway.post_json("/v1/automations", recurring).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["handle"].as_str(), Some(first_id.as_str()));

        let (status, body) = gateway.post_json("/v1/automations", precheck).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["handle"].as_str(), Some(first_precheck_id.as_str()));

        // 同键不同内容：409 冲突。
        let conflict = serde_json::json!({
            "request_key": "auto-req-recurring-1",
            "every": "1h",
            "title": "改成别的内容",
            "prompt": "另一个提示词"
        });
        let (status, body) = gateway.post_json("/v1/automations", conflict).await;
        assert_eq!(status, 409, "{body}");

        let (_, list) = gateway.get_json("/v1/automations?all=true").await;
        let recurring_rows: Vec<&serde_json::Value> = list["automations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| {
                row["kind"].as_str() == Some("every") && !row["builtin"].as_bool().unwrap_or(false)
            })
            .collect();
        assert_eq!(recurring_rows.len(), 2, "{recurring_rows:?}");
    }
}

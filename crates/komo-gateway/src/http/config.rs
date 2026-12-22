//! `/v1/models`、`/v1/config/check`、`/v1/config/reload`（W3 契约修订补的三个端点），
//! 以及 `/v1/config/{models,settings,env}` 那几组：从 Web 改模型配置、常用设置与环境变量
//! （§3「从 Web 改模型配置」「从 Web 改常用设置与环境变量」）。
//!
//! 产品逻辑都在 `komo_app::config_ops`，这里只解析请求、调一个方法、编码响应。

use axum::Json;
use axum::extract::{Path, State};
use komo_kernel::protocol::http::{
    ConfigCheckResponse, ConfigEditResponse, ConfigEnvResponse, ConfigModelsResponse,
    ConfigReloadResponse, ConfigSettingsResponse, ConfigVersionRequest, EnvSetRequest,
    ModelUpsertRequest, ModelsResponse, ProviderModelsRequest, ProviderModelsResponse,
    ProviderUpsertRequest, SettingRequest,
};

use super::Api;
use super::error::ApiResult;

/// `GET /v1/models`：可选模型清单。
pub async fn models(State(api): State<Api>) -> Json<ModelsResponse> {
    Json(api.state.app.config_ops().models())
}

/// `GET /v1/config/check`：只读，**不改变运行中的 Gateway**（§3 的命令表）。
pub async fn check(State(api): State<Api>) -> Json<ConfigCheckResponse> {
    Json(api.state.app.config_ops().check())
}

/// `POST /v1/config/reload`：校验通过才装，装完报告差异。
///
/// **校验不过走 `ErrorBody` 的 `config_invalid`，旧快照原样保留**（§3 第 1 步）。
pub async fn reload(State(api): State<Api>) -> ApiResult<Json<ConfigReloadResponse>> {
    Ok(Json(api.state.app.config_ops().reload().await?))
}

/// `GET /v1/config/models`：文件里写着的 provider 与 completion 模型，凭证只报在不在。
pub async fn model_settings(State(api): State<Api>) -> ApiResult<Json<ConfigModelsResponse>> {
    Ok(Json(api.state.app.config_ops().model_settings()?))
}

/// `PUT /v1/config/model-providers/{id}`
pub async fn put_provider(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ProviderUpsertRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .put_provider(&id, &request)
            .await?,
    ))
}

/// `POST /v1/config/provider-models`：设置页的"获取可用模型"。
pub async fn provider_models(
    State(api): State<Api>,
    Json(request): Json<ProviderModelsRequest>,
) -> ApiResult<Json<ProviderModelsResponse>> {
    Ok(Json(
        api.state.app.config_ops().provider_models(&request).await?,
    ))
}

/// `DELETE /v1/config/model-providers/{id}`
pub async fn delete_provider(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ConfigVersionRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .delete_provider(&id, &request)
            .await?,
    ))
}

/// `PUT /v1/config/models/{alias}`
pub async fn put_model(
    State(api): State<Api>,
    Path(alias): Path<String>,
    Json(request): Json<ModelUpsertRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .put_model(&alias, &request)
            .await?,
    ))
}

/// `DELETE /v1/config/models/{alias}`
pub async fn delete_model(
    State(api): State<Api>,
    Path(alias): Path<String>,
    Json(request): Json<ConfigVersionRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .delete_model(&alias, &request)
            .await?,
    ))
}

/// `GET /v1/config/settings`：常用设置白名单。
pub async fn settings(State(api): State<Api>) -> ApiResult<Json<ConfigSettingsResponse>> {
    Ok(Json(api.state.app.config_ops().settings()?))
}

/// `PUT /v1/config/settings/{key}`
pub async fn put_setting(
    State(api): State<Api>,
    Path(key): Path<String>,
    Json(request): Json<SettingRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .put_setting(&key, &request)
            .await?,
    ))
}

/// `GET /v1/config/env`：变量名与状态，不带值。
pub async fn env(State(api): State<Api>) -> ApiResult<Json<ConfigEnvResponse>> {
    Ok(Json(api.state.app.config_ops().env()?))
}

/// `PUT /v1/config/env`
pub async fn put_env(
    State(api): State<Api>,
    Json(request): Json<EnvSetRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(api.state.app.config_ops().put_env(&request).await?))
}

/// `DELETE /v1/config/env/{name}`
pub async fn delete_env(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(request): Json<ConfigVersionRequest>,
) -> ApiResult<Json<ConfigEditResponse>> {
    Ok(Json(
        api.state
            .app
            .config_ops()
            .delete_env(&name, &request)
            .await?,
    ))
}

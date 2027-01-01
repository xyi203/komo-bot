//! §13.1 的 axum 路由表。
//!
//! 「CLI 通过 HTTP 发命令，通过 SSE 观察运行。Gateway 内部采用函数调用，无需在本机
//! 模块之间再发 HTTP。」——所以这一层很薄：请求体 / 响应体就是 kernel 的协议类型，
//! 真正的动作在 [`GatewayState`] 上。
//!
//! **除 `GET /healthz`、`/auth/*` 与静态文件外统一认证**（所有 `/v1/**`），由 [`crate::auth`] 的 layer
//! 一次性挡住；所有路由之外还有一层 Host 校验（[`crate::web::host_guard`]）。

pub mod acp;
pub mod activity;
pub mod attachments;
pub mod auth;
pub mod bot_own;
pub mod bots;
pub mod cards;
pub mod config;
pub mod documents;
pub mod easytier;
pub mod error;
pub mod first_screen;
pub mod idempotency;
pub mod items;
pub mod library;
pub mod mcp;
pub mod memory;
pub mod push;
pub mod skills;
pub mod v2;
pub mod vault;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::routing::{delete, get, post, put};
use axum::{Router, extract::State};
use komo_kernel::protocol::PROTOCOL_VERSION;
use komo_kernel::protocol::http::HealthResponse;

use crate::auth::AuthService;
use crate::service::state::GatewayState;
use crate::web::{self, WebAuth};

use idempotency::Idempotency;

/// 路由共享的东西。
#[derive(Clone)]
pub struct Api {
    pub state: Arc<GatewayState>,
    pub idempotency: Arc<Idempotency>,
    /// Host 策略 / 静态目录（`docs/clients.md` D5、D6）。
    pub web: Arc<WebAuth>,
    /// 登录：OIDC、网页会话（`docs/redesign.md` §2.9）。
    pub auth: Arc<AuthService>,
    /// 等回调的网页 MCP 登录（`mcp::oauth_start` / `oauth_callback`）。
    pub mcp_logins: Arc<mcp::McpLogins>,
    /// 手机直连（`crate::easytier`）。
    pub easytier: Arc<crate::easytier::EasyTier>,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api").finish_non_exhaustive()
    }
}

impl Api {
    /// `listen` 是**实际绑定**的地址（端口 0 绑出来的也算），Host 校验放行它。
    pub fn new(state: Arc<GatewayState>, listen: SocketAddr) -> Self {
        let snapshot = state.snapshot();
        // `[web] serve = false`：网页单独发布，Gateway 不托管静态文件（fallback 对非 /v1 路径回 404）。
        let web_dir = if snapshot.start_only.web_serve {
            snapshot
                .start_only
                .web_dir
                .clone()
                .or_else(crate::web::default_web_dir)
        } else {
            None
        };
        // 公开地址的主机自动放行：它们是操作者在 `[auth.oidc]` 里写的，回调就落在它们上面。
        let mut trusted = snapshot.start_only.trusted_hosts.clone();
        if let Some(oidc) = &snapshot.start_only.oidc {
            for url in oidc.public_urls() {
                if let Ok(url) = reqwest::Url::parse(url)
                    && let Some(host) = url.host_str()
                {
                    trusted.push(match url.port() {
                        Some(port) => format!("{host}:{port}"),
                        None => host.to_string(),
                    });
                }
            }
        }
        let web = Arc::new(WebAuth::new(listen, &trusted, web_dir));
        let auth = Arc::new(AuthService::new(
            state.db.clone(),
            Arc::clone(&state.config),
            Arc::clone(&state.clock),
            state.token.clone(),
        ));
        let easytier = Arc::new(crate::easytier::EasyTier::new(
            &state.home,
            state.direct_bin.get().cloned(),
        ));
        Api {
            easytier,
            state,
            idempotency: Arc::new(Idempotency::new()),
            web,
            auth,
            mcp_logins: Arc::new(mcp::McpLogins::default()),
        }
    }
}

/// §13.1 的接口表，加上 W3 契约修订里的三个（`/v1/models`、`/v1/config/check`、
/// `/v1/config/reload`），以及 `/v1/home-session`。
///
/// 会话、run、树、事件、intervention、导出在 [`v2::routes`]（路径与协议类型不变，handler
/// 读写 `durable.db`）；memories、config、models、mcp、healthz 在这里。
pub fn router(api: Api) -> Router {
    let auth = Arc::clone(&api.auth);
    let hosts = Arc::clone(&api.web);
    // 登录相关的路由与健康检查不要求登录。
    let open = Router::new()
        .route("/healthz", get(healthz))
        .route(
            "/.well-known/acme-challenge/{token}",
            get(easytier::challenge),
        )
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/app", get(auth::app_login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/auth/local", get(auth::local_login))
        // 自己认人：没登录也回 200，只带登录状态。
        .route("/v1/first-screen", get(first_screen::get))
        // 外部 agent 用它那一轮的凭证来（`docs/acp.md` §6），不是用户的登录。
        .route(komo_app::runtime::driver::desk::PATH, post(acp::tools))
        // MCP 授权回调自己认人（没登录跳去登录再回来），发起它的凭据与回调的浏览器常常不是同一条。
        .route("/v1/mcp/{name}/oauth/callback", get(mcp::oauth_callback));
    let guarded = shared_routes()
        .merge(v2::routes())
        .route("/v1/auth/local-link", post(auth::local_link))
        .route("/v1/auth/sessions", get(auth::sessions))
        .route("/v1/auth/sessions/{id}", delete(auth::revoke))
        .layer(axum::middleware::from_fn_with_state(
            auth,
            crate::auth::check,
        ));

    // 其余路径是网页壳的静态文件（`/v1/*` 在 fallback 里回 JSON 404）。Host 校验在最外层，
    // 连静态文件与 /healthz 一起挡。
    open.merge(guarded)
        .fallback(web::fallback)
        .with_state(api)
        .layer(axum::middleware::from_fn_with_state(hosts, web::host_guard))
}

/// memories、matters、config、models、mcp 这几组路由（handler 在本目录，不碰存储模型）。
fn shared_routes() -> Router<Api> {
    Router::new()
        .route("/v1/bots", get(bots::list).post(bots::create))
        .route(
            "/v1/bots/{id}",
            get(bots::detail).put(bots::update).delete(bots::delete),
        )
        .route("/v1/bots/{id}/activity", get(bots::activity))
        .route("/v1/activity", get(activity::overview))
        .route("/v1/workers/{id}", get(activity::worker))
        .route(
            "/v1/bots/{id}/archived-workers",
            get(bots::archived_workers),
        )
        .route("/v1/bots/{id}/skills", get(bot_own::skills))
        .route(
            "/v1/bots/{id}/skills/{name}",
            put(bot_own::put_skill).delete(bot_own::delete_skill),
        )
        .route("/v1/bots/{id}/references", get(bot_own::references))
        .route(
            "/v1/bots/{id}/references/{name}",
            put(bot_own::put_reference)
                .delete(bot_own::delete_reference)
                .layer(axum::extract::DefaultBodyLimit::max(
                    komo_app::bot_files::own::REFERENCE_LIMIT,
                )),
        )
        .route("/v1/bots/{id}/documents", get(documents::bot_list))
        .route(
            "/v1/bots/{id}/documents/{*path}",
            get(documents::bot_get)
                .put(documents::bot_put)
                .post(documents::bot_restore),
        )
        .route("/v1/bots/{id}/memory", post(documents::bot_memory))
        .route("/v1/bots/{id}/greeting", get(bots::greeting))
        .route("/v1/bot-templates", get(bots::templates))
        .route("/v1/library", get(library::list))
        .route("/v1/library/{id}", put(library::update))
        .route("/v1/library/{id}/file", get(library::file))
        .route("/v1/shared/documents", get(documents::shared_list))
        .route(
            "/v1/shared/documents/{*path}",
            get(documents::shared_get)
                .put(documents::shared_put)
                .post(documents::shared_restore),
        )
        .route("/v1/shared/memory", post(documents::shared_memory))
        .route(
            "/v1/sessions/{id}/memory-changes",
            get(documents::session_changes),
        )
        .route("/v1/memory-provider", get(memory::provider))
        .route("/v1/memory/recall", post(memory::recall))
        .route("/v1/memory/migrate", post(memory::migrate))
        .route("/v1/matters", get(items::list).post(items::add))
        .route("/v1/matters/{id}", get(items::show))
        .route(
            "/v1/matters/{id}/chat",
            post(items::bind_chat).delete(items::unbind_chat),
        )
        .route("/v1/matters/{id}/{action}", post(items::act))
        .route("/v1/models", get(config::models))
        .route("/v1/config/check", get(config::check))
        .route("/v1/config/reload", post(config::reload))
        .route("/v1/config/models", get(config::model_settings))
        .route(
            "/v1/config/model-providers/{id}",
            put(config::put_provider).delete(config::delete_provider),
        )
        .route("/v1/config/provider-models", post(config::provider_models))
        .route("/v1/config/settings", get(config::settings))
        .route("/v1/config/settings/{key}", put(config::put_setting))
        .route("/v1/config/env", get(config::env).put(config::put_env))
        .route("/v1/config/env/{name}", delete(config::delete_env))
        .route("/v1/cards/{id}", post(cards::act))
        .route("/v1/permissions", get(cards::permissions))
        .route("/v1/permissions/{id}", delete(cards::forget))
        .route("/v1/vault", get(vault::list))
        .route("/v1/vault/{name}", put(vault::put).delete(vault::remove))
        .route(
            "/v1/attachments",
            post(attachments::upload).layer(axum::extract::DefaultBodyLimit::max(
                attachments::BODY_LIMIT_BYTES,
            )),
        )
        .route("/v1/attachments/{inbox}/{name}", get(attachments::image))
        .route("/v1/mcp", get(mcp::list))
        .route("/v1/mcp/reconnect", post(mcp::reconnect))
        .route("/v1/mcp/{name}", put(mcp::set_server))
        .route("/v1/mcp/{name}/oauth/start", post(mcp::oauth_start))
        .route("/v1/mcp/{name}/permissions", put(mcp::set_permissions))
        .route("/v1/mcp/{name}/disconnect", post(mcp::disconnect))
        .route("/v1/acp", get(acp::list))
        .route("/v1/acp/{name}", put(acp::put).delete(acp::remove))
        .route("/v1/acp/{name}/check", post(acp::check))
        .route("/v1/direct", get(easytier::config))
        .route("/v1/direct/relay", get(easytier::relay))
        .route("/v1/direct/relay/{id}", post(easytier::relay_send))
        .route("/v1/push/key", get(push::key))
        .route(
            "/v1/push/subscriptions",
            post(push::subscribe).delete(push::unsubscribe),
        )
        .route("/v1/skills", get(skills::list))
        .route("/v1/skills/{name}", put(skills::set))
}

/// `GET /healthz`：最小健康检查与**实例标识**。
///
/// 「检查 Gateway 健康状态与实例身份，**不能只凭 PID 或端口判断**」（§3）。
async fn healthz(State(api): State<Api>) -> Json<HealthResponse> {
    Json(HealthResponse {
        instance_id: api.state.instance_id.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        started_at: api.state.started_at,
        data_dir: api.state.home.display().to_string(),
        public_url: api.auth.oidc_config().map(|oidc| oidc.public_url.clone()),
        telemetry: api
            .state
            .telemetry
            .get()
            .map(|status| status.health())
            .unwrap_or_default(),
    })
}

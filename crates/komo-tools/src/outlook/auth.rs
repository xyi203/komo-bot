//! 微软账号的网页授权（授权码 + PKCE）与 token 刷新。凭证文件只存 refresh token，access token 只在
//! 内存里。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use komo_kernel::pkce;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::{Endpoints, OutlookError};
use crate::mcp_auth::RegisteredClient;

/// 个人账号的租户别名。工作账号写自己的租户 ID 或 `organizations`。
pub const PERSONAL_TENANT: &str = "consumers";

const SCOPES: &str = "offline_access https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send";

/// 提前这么久换新 token，免得请求在路上过期。
const REFRESH_MARGIN: Duration = Duration::from_secs(120);

#[derive(Serialize, Deserialize)]
struct Credentials {
    client_id: String,
    tenant: String,
    refresh_token: String,
}

/// 没有文件，或文件是给别的应用 / 租户的，都是 `None`。
fn load(path: &Path, client_id: &str, tenant: &str) -> Result<Option<Credentials>, OutlookError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(file_error(path, error)),
    };
    let credentials: Credentials = serde_json::from_slice(&bytes)
        .map_err(|error| file_error(path, format!("解析失败：{error}")))?;
    Ok((credentials.client_id == client_id && credentials.tenant == tenant).then_some(credentials))
}

fn save(path: &Path, credentials: &Credentials) -> Result<(), OutlookError> {
    let body = serde_json::to_vec_pretty(credentials).map_err(|error| file_error(path, error))?;
    crate::mcp_auth::write_private(path, &body).map_err(|error| file_error(path, error))
}

fn file_error(path: &Path, error: impl std::fmt::Display) -> OutlookError {
    OutlookError::Failed(format!("{}：{error}", path.display()))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct AuthFailure {
    error: String,
    #[serde(default)]
    error_description: String,
}

impl AuthFailure {
    /// 说明后面跟着的 Trace ID 与时间戳对人没用。
    fn message(&self) -> String {
        let detail = self
            .error_description
            .split(" Trace ID:")
            .next()
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default();
        format!("{} {detail}", self.error).trim().to_string()
    }
}

enum AuthReply {
    Ok(TokenResponse),
    Rejected(AuthFailure),
}

fn endpoint(login: &Url, tenant: &str, name: &str) -> Url {
    let mut url = login.clone();
    url.path_segments_mut()
        .expect("登录地址是 https")
        .pop_if_empty()
        .extend([tenant, "oauth2", "v2.0", name]);
    url
}

/// 向 token 端点发一次表单。`Err` 只表示网络或格式问题，被拒绝是 [`AuthReply::Rejected`]。
async fn request_token(
    http: &reqwest::Client,
    login: &Url,
    tenant: &str,
    client: &RegisteredClient,
    form: &[(&str, &str)],
) -> Result<AuthReply, OutlookError> {
    let failed = |error: reqwest::Error| {
        OutlookError::Failed(format!("微软登录服务请求失败：{}", error.without_url()))
    };
    let mut form = form.to_vec();
    form.push(("client_id", &client.id));
    form.push(("scope", SCOPES));
    if let Some(secret) = &client.secret {
        form.push(("client_secret", secret));
    }
    let response = http
        .post(endpoint(login, tenant, "token"))
        .form(&form)
        .send()
        .await
        .map_err(failed)?;
    let status = response.status();
    let body = response.bytes().await.map_err(failed)?;
    if status.is_success() {
        return serde_json::from_slice(&body)
            .map(AuthReply::Ok)
            .map_err(|_| OutlookError::Failed("微软登录服务的响应格式不对".into()));
    }
    serde_json::from_slice(&body)
        .map(AuthReply::Rejected)
        .map_err(|_| OutlookError::Failed(format!("微软登录服务返回 {status}")))
}

/// 一次等回调的网页授权。
pub struct Login {
    http: reqwest::Client,
    login: Url,
    client: RegisteredClient,
    tenant: String,
    path: PathBuf,
    redirect_uri: String,
    verifier: String,
    pub authorization_url: String,
    /// 授权地址里的 `state`，回调靠它对号。
    pub state: String,
}

impl Login {
    /// 备好授权地址，不联网。`path` 是登录成功后写凭证的地方。
    pub fn begin(
        client: RegisteredClient,
        tenant: &str,
        path: PathBuf,
        redirect_uri: &str,
    ) -> Result<Self, OutlookError> {
        let login = Endpoints::current().login;
        Self::begin_at(login, client, tenant, path, redirect_uri)
    }

    pub(super) fn begin_at(
        login: Url,
        client: RegisteredClient,
        tenant: &str,
        path: PathBuf,
        redirect_uri: &str,
    ) -> Result<Self, OutlookError> {
        let verifier = pkce::random_token();
        let state = pkce::random_token();
        let mut url = endpoint(&login, tenant, "authorize");
        url.query_pairs_mut()
            .append_pair("client_id", &client.id)
            .append_pair("response_type", "code")
            .append_pair("response_mode", "query")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", SCOPES)
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce::s256_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            // 浏览器里登着好几个微软账号时，让人选接哪个邮箱。
            .append_pair("prompt", "select_account");
        Ok(Self {
            http: super::http_client()?,
            login,
            client,
            tenant: tenant.to_string(),
            path,
            redirect_uri: redirect_uri.to_string(),
            verifier,
            authorization_url: url.into(),
            state,
        })
    }

    /// 拿回调带回来的 `code` 换 token，写凭证文件。
    pub async fn complete(&self, code: &str) -> Result<(), OutlookError> {
        let reply = request_token(
            &self.http,
            &self.login,
            &self.tenant,
            &self.client,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.redirect_uri),
                ("code_verifier", &self.verifier),
            ],
        )
        .await?;
        let token = match reply {
            AuthReply::Ok(token) => token,
            AuthReply::Rejected(failure) => return Err(OutlookError::Failed(failure.message())),
        };
        let refresh_token = token
            .refresh_token
            .ok_or_else(|| OutlookError::Failed("微软没有给 refresh token，登录没有保存".into()))?;
        save(
            &self.path,
            &Credentials {
                client_id: self.client.id.clone(),
                tenant: self.tenant.clone(),
                refresh_token,
            },
        )
    }
}

struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// access token 的来源：内存里的没过期就用，过期了拿文件里的 refresh token 换，新的写回去。
pub(super) struct TokenSource {
    http: reqwest::Client,
    login: Url,
    client: RegisteredClient,
    tenant: String,
    path: PathBuf,
    cached: Mutex<Option<CachedToken>>,
}

impl TokenSource {
    pub(super) fn new(
        http: reqwest::Client,
        login: Url,
        client: RegisteredClient,
        tenant: &str,
        path: PathBuf,
    ) -> Self {
        Self {
            http,
            login,
            client,
            tenant: tenant.to_string(),
            path,
            cached: Mutex::new(None),
        }
    }

    fn credentials(&self) -> Result<Option<Credentials>, OutlookError> {
        load(&self.path, &self.client.id, &self.tenant)
    }

    pub(super) fn signed_in(&self) -> Result<bool, OutlookError> {
        Ok(self.credentials()?.is_some())
    }

    pub(super) async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }

    pub(super) async fn access_token(&self) -> Result<String, OutlookError> {
        let mut cached = self.cached.lock().await;
        if let Some(token) = &*cached
            && Instant::now() < token.expires_at
        {
            return Ok(token.access_token.clone());
        }
        let mut credentials = self
            .credentials()?
            .ok_or_else(|| OutlookError::NeedsLogin("没有登录凭证".into()))?;
        let reply = request_token(
            &self.http,
            &self.login,
            &self.tenant,
            &self.client,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &credentials.refresh_token),
            ],
        )
        .await?;
        let token = match reply {
            AuthReply::Ok(token) => token,
            AuthReply::Rejected(failure) => {
                return Err(match failure.error.as_str() {
                    "invalid_grant" | "interaction_required" => {
                        OutlookError::NeedsLogin(failure.message())
                    }
                    _ => OutlookError::Failed(format!("微软拒绝刷新登录：{}", failure.message())),
                });
            }
        };
        if let Some(refresh_token) = token.refresh_token {
            credentials.refresh_token = refresh_token;
            save(&self.path, &credentials)?;
        }
        *cached = Some(CachedToken {
            access_token: token.access_token.clone(),
            expires_at: Instant::now()
                + Duration::from_secs(token.expires_in).saturating_sub(REFRESH_MARGIN),
        });
        Ok(token.access_token)
    }
}

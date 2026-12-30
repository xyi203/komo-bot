//! MCP 的 OAuth（`docs/mcp.md` §2.1）：`[mcp.servers.<name>]` 写了 `oauth = true` 的 HTTP
//! 服务器，token 不在 `.env`，在 `<数据目录>/mcp/<name>/credentials.json`（0600）。
//!
//! - **在网页的「设置 → 连接」里登录**：授权码 + PKCE，回调落在 Gateway 的公开地址上。
//! - 客户端靠动态注册（RFC 7591）拿 `client_id`，与 token 存在同一份文件里；配了 `oauth_client_id` 就用
//!   那个预先登记的，client secret 只在 `.env`，登录与刷新时都带上。
//! - **取用与刷新交给 rmcp**：Gateway 连接时用 [`authorized_manager`] 装好的管理器，每次请求
//!   从文件读 token，快过期时用 refresh token 换新并写回。服务器不发 refresh token 时，
//!   过期了就要重新登录——新 token 写进同一份文件，在跑的 Gateway 下一次请求就读到。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use komo_kernel::protocol::config::McpOauthClient;
use komo_llm::Secrets;
pub use rmcp::transport::auth::AuthorizationSession as WebAuthorizationSession;
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession, CredentialStore,
    OAuthClientConfig, StoredCredentials,
};

/// 凭证文件在数据目录里的位置：`<数据目录>/mcp/<server>/credentials.json`。
pub fn credentials_path(data_dir: &Path, server: &str) -> PathBuf {
    data_dir.join("mcp").join(server).join("credentials.json")
}

/// 退出登录：删掉存着的凭证。没登录过也算成。
pub fn forget(data_dir: &Path, server: &str) -> std::io::Result<()> {
    match std::fs::remove_file(credentials_path(data_dir, server)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum McpAuthError {
    #[error("{0}")]
    Auth(#[from] AuthError),
    #[error("没有存过密钥 {0}")]
    MissingSecret(String),
}

/// 预先登记的客户端，secret 已从 `.env` 取出。不实现 `Debug`，免得 secret 进日志。
pub struct RegisteredClient {
    pub(crate) id: String,
    pub(crate) secret: Option<String>,
}

impl RegisteredClient {
    pub fn resolve(
        client: Option<&McpOauthClient>,
        secrets: &Secrets,
    ) -> Result<Option<Self>, McpAuthError> {
        let Some(client) = client else {
            return Ok(None);
        };
        let secret = match &client.secret_env {
            Some(key) => Some(
                secrets
                    .get(key)
                    .ok_or_else(|| McpAuthError::MissingSecret(key.clone()))?
                    .to_string(),
            ),
            None => None,
        };
        Ok(Some(Self {
            id: client.id.clone(),
            secret,
        }))
    }
}

/// 一份凭证文件，实现 rmcp 的 [`CredentialStore`]：读写都整份进出，写是临时文件 + rename
/// （刷新写回时别人不会读到半份）。
#[derive(Debug, Clone)]
pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

fn store_error(path: &Path, message: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(format!("{}：{message}", path.display()))
}

#[async_trait]
impl CredentialStore for FileCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match tokio::fs::read(&self.path).await {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|error| store_error(&self.path, format!("解析失败：{error}"))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(store_error(&self.path, error)),
        }
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || save_file(&path, &credentials))
            .await
            .map_err(|error| store_error(&self.path, error))?
    }

    async fn clear(&self) -> Result<(), AuthError> {
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(store_error(&self.path, error)),
        }
    }
}

fn save_file(path: &Path, credentials: &StoredCredentials) -> Result<(), AuthError> {
    let body = serde_json::to_vec_pretty(credentials)
        .map_err(|error| store_error(path, format!("序列化失败：{error}")))?;
    write_private(path, &body).map_err(|error| store_error(path, error))
}

/// 写一份只有自己能读的文件（0600）：临时文件 + rename。
pub(crate) fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("没有父目录"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(body)?;
    tmp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Gateway 连接时用：从凭证文件装好一个管理器。`Ok(None)` = 还没登录过（或授权服务器换了、
/// 旧凭证被清掉），该去网页登录。
pub async fn authorized_manager(
    url: &str,
    path: &Path,
    client: Option<&RegisteredClient>,
) -> Result<Option<AuthorizationManager>, AuthError> {
    let mut manager = crate::mcp_oauth_http::manager(url).await?;
    manager.set_credential_store(FileCredentialStore::new(path));
    if !manager.initialize_from_store().await? {
        return Ok(None);
    }
    // 凭证文件里只有 client_id：不补上 secret，刷新会被授权服务器拒掉。
    if let Some(RegisteredClient {
        id,
        secret: Some(secret),
    }) = client
    {
        manager.configure_client(OAuthClientConfig::new(id, url).with_client_secret(secret))?;
    }
    Ok(Some(manager))
}

/// 发现授权服务器 → 动态注册（`client` 有就不注册）→ 备好一次授权会话（含授权地址）。本机命令行（回调听本机随机端口）与
/// Gateway 的网页登录（回调是 `<public_url>/v1/mcp/<name>/oauth/callback`）共用；之后拿浏览器带回来的
/// 回调地址调 [`AuthorizationSession::handle_callback_url`] 换 token，token 经 `path` 的凭证文件落盘。
pub async fn begin_session(
    url: &str,
    path: &Path,
    redirect_uri: &str,
    client: Option<&RegisteredClient>,
    scopes: &[String],
) -> Result<AuthorizationSession, McpAuthError> {
    let mut manager = crate::mcp_oauth_http::manager(url).await?;
    manager.set_credential_store(FileCredentialStore::new(path));
    let resolution = manager.resolve_metadata().await?;
    manager.set_metadata(resolution.metadata);
    let mut request = AuthorizationRequest::new(redirect_uri)
        .with_client_name("komo")
        .with_application_type(application_type(redirect_uri))
        .with_scopes(scopes);
    if let Some(client) = client {
        request = request.with_preregistered_client(&client.id);
        if let Some(secret) = &client.secret {
            request = request.with_client_secret(secret);
        }
    }
    let mut session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_manager, error)| McpAuthError::from(error))?;
    session.auth_url = ask_google_for_offline(&session.auth_url);
    Ok(session)
}

/// Google 不在元数据里声明 `offline_access`，rmcp 就不会要：得自己带 `access_type=offline` 才拿得到
/// refresh token，同一个客户端第二次登录时还要 `prompt=consent`。少了它们每小时要重新登录。
/// 别家的授权地址原样返回。
fn ask_google_for_offline(auth_url: &str) -> String {
    match reqwest::Url::parse(auth_url) {
        Ok(mut url) if url.host_str() == Some("accounts.google.com") => {
            url.query_pairs_mut()
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
            url.into()
        }
        _ => auth_url.to_string(),
    }
}

/// 动态注册时报的应用类型：回调在本机是 `native`，在公开地址是 `web`。按 OIDC 核对的授权服务器会拒掉
/// 类型与回调对不上的注册。
fn application_type(redirect_uri: &str) -> &'static str {
    let local = reqwest::Url::parse(redirect_uri)
        .is_ok_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")));
    if local { "native" } else { "web" }
}

/// 拿浏览器带回来的完整回调地址（含 `code` 与 `state`）换 token，经凭证文件落盘。
pub async fn complete_session(
    session: &AuthorizationSession,
    callback_url: &str,
) -> Result<(), McpAuthError> {
    session.handle_callback_url(callback_url).await?;
    Ok(())
}

/// 授权地址里的 `state`（CSRF 令牌）：网页登录用它把回调对回等着的那次会话。
pub fn authorization_state(auth_url: &str) -> Option<String> {
    query_value(auth_url, "state")
}

fn query_value(url: &str, key: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_callback_registers_as_native_and_a_public_one_as_web() {
        for (redirect_uri, expected) in [
            ("http://127.0.0.1:4321/callback", "native"),
            ("http://localhost:4321/callback", "native"),
            ("http://[::1]:4321/callback", "native"),
            ("https://komo.example.com/v1/mcp/x/oauth/callback", "web"),
            ("https://localhost.example.com/callback", "web"),
        ] {
            assert_eq!(application_type(redirect_uri), expected, "{redirect_uri}");
        }
    }

    #[test]
    fn only_google_is_asked_for_offline_access() {
        assert_eq!(
            ask_google_for_offline("https://accounts.google.com/o/oauth2/v2/auth?state=s"),
            "https://accounts.google.com/o/oauth2/v2/auth?state=s&access_type=offline&prompt=consent"
        );
        let other = "https://mcp.linear.app/authorize?state=s";
        assert_eq!(ask_google_for_offline(other), other);
    }

    #[tokio::test]
    async fn the_file_store_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = credentials_path(dir.path(), "devops");
        let store = FileCredentialStore::new(&path);
        assert!(store.load().await.unwrap().is_none());

        let token: rmcp::transport::auth::OAuthTokenResponse = serde_json::from_value(
            serde_json::json!({"access_token": "secret", "token_type": "Bearer", "expires_in": 3600}),
        )
        .unwrap();
        store
            .save(StoredCredentials::new(
                "client-1".into(),
                Some(token),
                vec![],
                Some(1_000),
            ))
            .await
            .unwrap();

        let loaded = store.load().await.unwrap().unwrap();
        assert_eq!(loaded.client_id, "client-1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        store.clear().await.unwrap();
        assert!(store.load().await.unwrap().is_none());
    }
}

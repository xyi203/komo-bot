//! Gmail 的草稿，直接调 REST API（Google 的 MCP 服务器没有发送工具）。用的是那台服务器登录时
//! 存下的 token。

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use komo_kernel::protocol::config::McpOauthClient;
use komo_llm::Secrets;
use reqwest::{Method, StatusCode, Url};
use rmcp::transport::auth::{AuthError, AuthorizationManager};
use serde_json::{Value, json};

use super::mime::{self, Changes, Part};
use super::{Draft, Edit, MailError, address_set, same_text};
use crate::mcp_auth::RegisteredClient;

/// 带附件的原文整封上传，比读邮件慢。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const API: &str = "https://gmail.googleapis.com/gmail/v1";

#[derive(Clone)]
pub(super) struct Endpoints {
    pub api: Url,
    /// 登录发现与刷新用的 MCP 服务器地址。
    pub resource: String,
}

impl Endpoints {
    fn current(resource: &str) -> Self {
        #[cfg(feature = "test-support")]
        if let Some(endpoints) = super::test_support::endpoints() {
            return endpoints;
        }
        Self {
            api: Url::parse(API).expect("写死的地址"),
            resource: resource.to_string(),
        }
    }
}

pub(super) struct Account {
    pub(super) endpoints: Endpoints,
    credentials: PathBuf,
    client: Option<McpOauthClient>,
    secrets: Secrets,
}

impl Account {
    pub(super) fn new(
        url: &str,
        credentials: PathBuf,
        client: Option<McpOauthClient>,
        secrets: Secrets,
    ) -> Self {
        Self {
            endpoints: Endpoints::current(url),
            credentials,
            client,
            secrets,
        }
    }

    pub(super) async fn open(&self) -> Result<Session, MailError> {
        let client = RegisteredClient::resolve(self.client.as_ref(), &self.secrets)
            .map_err(|error| MailError::Failed(error.to_string()))?;
        let manager = crate::mcp_auth::authorized_manager(
            &self.endpoints.resource,
            &self.credentials,
            client.as_ref(),
        )
        .await
        .map_err(auth_error)?
        .ok_or_else(|| MailError::NeedsLogin("Gmail 还没登录".into()))?;
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| MailError::Failed(error.to_string()))?;
        Ok(Session {
            http,
            api: self.endpoints.api.clone(),
            manager,
        })
    }
}

fn auth_error(error: AuthError) -> MailError {
    match error {
        AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_) => {
            MailError::NeedsLogin("Google 不再认这次登录".into())
        }
        other => MailError::Failed(format!(
            "Google 登录出错：{}",
            crate::mcp_issue::reason(&other)
        )),
    }
}

pub(super) struct Session {
    http: reqwest::Client,
    api: Url,
    manager: AuthorizationManager,
}

struct Stored {
    raw: Vec<u8>,
    thread: Option<String>,
}

impl Session {
    pub(super) async fn draft(&self, id: &str) -> Result<Draft, MailError> {
        let stored = self.fetch(id).await?;
        let part = Part::parse(&stored.raw);
        let content = part.content();
        let from = match part.from() {
            Some(from) => Some(from),
            None => self
                .request(Method::GET, self.url(&["profile"]), None)
                .await?["emailAddress"]
                .as_str()
                .map(str::to_string),
        };
        Ok(Draft {
            from,
            to: part.addresses("to"),
            cc: part.addresses("cc"),
            bcc: part.addresses("bcc"),
            subject: part.subject(),
            body: content.body,
            quoted: content.quote.is_some(),
            attachments: content.attachments,
            body_locked: content.locked,
        })
    }

    pub(super) async fn send(&self, id: &str, edit: &Edit) -> Result<(), MailError> {
        let stored = self.fetch(id).await?;
        let part = Part::parse(&stored.raw);
        let content = part.content();
        let body = match &edit.body {
            None => None,
            Some(_) if content.locked.is_some() => {
                return Err(MailError::Failed(format!(
                    "{}，没有发送",
                    content.locked.unwrap_or_default()
                )));
            }
            Some(body) if same_text(body, &content.body) => None,
            Some(body) => Some(match &content.quote {
                Some(quote) => format!("{}\n\n{quote}\n", body.trim_end()),
                None => body.clone(),
            }),
        };
        let changed = |name: &str, wanted: &[super::Address]| {
            let now: Vec<_> = part
                .addresses(name)
                .iter()
                .map(|shown| {
                    super::Address::parse(shown).map_or_else(|| shown.clone(), |a| a.email)
                })
                .collect();
            address_set(now.iter().map(String::as_str))
                != address_set(wanted.iter().map(|a| a.email.as_str()))
        };
        let changes = Changes {
            to: changed("to", &edit.to).then_some(&edit.to[..]),
            cc: changed("cc", &edit.cc).then_some(&edit.cc[..]),
            subject: (edit.subject.trim() != part.subject().trim()).then_some(&edit.subject),
            body: body.as_deref(),
        };
        // 没改也带上原文：发出去的就是刚读到、核对过的那一版。
        let mut message = json!({ "raw": URL_SAFE.encode(mime::rewrite(&stored.raw, &changes)) });
        if let Some(thread) = &stored.thread {
            message["threadId"] = json!(thread);
        }
        self.request(
            Method::POST,
            self.url(&["drafts", "send"]),
            Some(json!({ "id": id, "message": message })),
        )
        .await?;
        Ok(())
    }

    async fn fetch(&self, id: &str) -> Result<Stored, MailError> {
        let mut url = self.url(&["drafts", id]);
        url.query_pairs_mut().append_pair("format", "raw");
        let draft = self.request(Method::GET, url, None).await?;
        let raw = draft["message"]["raw"]
            .as_str()
            .and_then(|raw| mime::base64_lenient(raw.as_bytes(), true))
            .filter(|raw| !raw.is_empty())
            .ok_or_else(|| MailError::Failed("Gmail 没给出草稿原文".into()))?;
        Ok(Stored {
            raw,
            thread: draft["message"]["threadId"].as_str().map(str::to_string),
        })
    }

    fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.api.clone();
        url.path_segments_mut()
            .expect("Gmail 地址是 https")
            .pop_if_empty()
            .extend(["users", "me"])
            .extend(segments);
        url
    }

    /// POST 只有发送一种：到了对面却没拿到明确答复就是结果不明。
    async fn request(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
    ) -> Result<Value, MailError> {
        let failure = |maybe_done: bool, message: String| {
            if maybe_done && method == Method::POST {
                MailError::Uncertain(message)
            } else {
                MailError::Failed(message)
            }
        };
        let mut retried = false;
        loop {
            let token = self.manager.get_access_token().await.map_err(auth_error)?;
            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .bearer_auth(token);
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = request.send().await.map_err(|error| {
                let sent = !error.is_connect();
                failure(sent, format!("连不上 Gmail：{}", error.without_url()))
            })?;
            let status = response.status();
            // 401 = 没执行：token 被提前吊销时换一个再试。
            if status == StatusCode::UNAUTHORIZED {
                if retried {
                    return Err(MailError::NeedsLogin("Gmail 不认这次登录".into()));
                }
                retried = true;
                self.manager.refresh_token().await.map_err(auth_error)?;
                continue;
            }
            let text = response.text().await;
            if status.is_success() {
                let text = text.map_err(|error| {
                    failure(true, format!("Gmail 的响应没收完：{}", error.without_url()))
                })?;
                return Ok(serde_json::from_str(&text).unwrap_or_default());
            }
            let text = text.unwrap_or_default();
            if status == StatusCode::NOT_FOUND {
                return Err(MailError::Failed("草稿不在了（可能已经发出或删掉）".into()));
            }
            if status == StatusCode::FORBIDDEN
                && (text.contains("accessNotConfigured") || text.contains("SERVICE_DISABLED"))
            {
                return Err(MailError::Failed(
                    "Google Cloud 项目里还没启用 Gmail API：到 Google Cloud 控制台启用它，再发一次"
                        .into(),
                ));
            }
            let value: Value = serde_json::from_str(&text).unwrap_or_default();
            let message = format!(
                "Gmail 返回 {}：{}",
                status.as_u16(),
                value["error"]["message"].as_str().unwrap_or_default(),
            );
            return Err(failure(status.is_server_error(), message));
        }
    }
}

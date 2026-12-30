//! 草稿卡片（[`crate::mail`]）的 Outlook 一侧：读草稿，带着用户的改动发出去。

use std::path::PathBuf;

use komo_kernel::protocol::config::McpOauthClient;
use komo_llm::Secrets;
use reqwest::Method;
use serde_json::{Value, json};

use super::auth::TokenSource;
use super::graph::{BodyFormat, Graph, recipients};
use super::{Endpoints, OutlookError, http_client, quote};
use crate::mail::{Address, Draft, Edit, MailError, address_set, html, same_text};
use crate::mcp_auth::RegisteredClient;

const DRAFT_FIELDS: &str =
    "id,subject,isDraft,from,sender,toRecipients,ccRecipients,bccRecipients,hasAttachments,body";
const RICH: &str = "带格式，正文要改请在 Outlook 里改";

pub(crate) fn mailbox(
    client: &McpOauthClient,
    tenant: &str,
    credentials: PathBuf,
    secrets: &Secrets,
) -> Result<Outlook, MailError> {
    let client = RegisteredClient::resolve(Some(client), secrets)
        .map_err(|error| MailError::Failed(error.to_string()))?
        .expect("给了客户端");
    let endpoints = Endpoints::current();
    let http = http_client()?;
    let tokens = TokenSource::new(http.clone(), endpoints.login, client, tenant, credentials);
    Ok(Outlook {
        graph: Graph::new(http, endpoints.graph, tokens),
    })
}

impl From<OutlookError> for MailError {
    fn from(error: OutlookError) -> Self {
        match error {
            OutlookError::Failed(message) => Self::Failed(message),
            OutlookError::Uncertain(message) => Self::Uncertain(message),
            OutlookError::NeedsLogin(message) => Self::NeedsLogin(message),
        }
    }
}

/// 发送之前的任何一步出错，邮件都确定没发。
fn not_sent(error: OutlookError) -> MailError {
    match error {
        OutlookError::Uncertain(message) => MailError::Failed(format!("没有发送：{message}")),
        other => other.into(),
    }
}

/// 一份草稿此刻的样子。
struct Current {
    message: Value,
    /// 自己写的部分。
    body: String,
    /// 有引文时的整段 HTML。
    quoted: Option<String>,
    locked: bool,
}

pub(crate) struct Outlook {
    pub(super) graph: Graph,
}

impl Outlook {
    async fn current(&self, id: &str) -> Result<Current, MailError> {
        let message = self.graph.draft(id, DRAFT_FIELDS, BodyFormat::Html).await?;
        let content = message["body"]["content"].as_str().unwrap_or_default();
        let split = (message["body"]["contentType"] != "text")
            .then(|| quote::split(content))
            .flatten();
        let (body, quoted, locked) = match split {
            Some(split) => (
                html::to_text(split.own()),
                Some(content.to_string()),
                html::loses(split.own(), html::STRUCTURE),
            ),
            None => {
                let text = self.graph.draft(id, "body", BodyFormat::Text).await?;
                (
                    text["body"]["content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    None,
                    html::loses(content, html::STRUCTURE),
                )
            }
        };
        Ok(Current {
            message,
            body,
            quoted,
            locked,
        })
    }

    pub(crate) async fn read(&self, id: &str) -> Result<Draft, MailError> {
        let current = self.current(id).await?;
        let message = &current.message;
        if message["isDraft"] != true {
            return Err(MailError::Failed("这封不是草稿（可能已经发出）".into()));
        }
        let list = |key: &str| {
            message[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(shown)
                .collect::<Vec<_>>()
        };
        let attachments = if message["hasAttachments"] == true {
            self.graph.attachment_names(id).await?
        } else {
            Vec::new()
        };
        Ok(Draft {
            from: shown(&message["from"]).or_else(|| shown(&message["sender"])),
            to: list("toRecipients"),
            cc: list("ccRecipients"),
            bcc: list("bccRecipients"),
            subject: message["subject"].as_str().unwrap_or_default().to_string(),
            body: current.body,
            quoted: current.quoted.is_some(),
            attachments,
            body_locked: current.locked.then(|| RICH.to_string()),
        })
    }

    pub(crate) async fn send(&self, id: &str, edit: &Edit) -> Result<(), MailError> {
        let current = self.current(id).await?;
        let message = &current.message;
        if message["isDraft"] != true {
            return Err(MailError::Failed(
                "这封不是草稿（可能已经发出），没有发送".into(),
            ));
        }
        let mut patch = serde_json::Map::new();
        for (key, wanted) in [("toRecipients", &edit.to), ("ccRecipients", &edit.cc)] {
            if emails(&message[key]) != wanted_set(wanted) {
                patch.insert(key.into(), recipients(wanted));
            }
        }
        if edit.subject != message["subject"].as_str().unwrap_or_default() {
            patch.insert("subject".into(), json!(edit.subject));
        }
        if let Some(body) = &edit.body {
            if current.locked {
                return Err(MailError::Failed(format!("{RICH}，没有发送")));
            }
            if !same_text(body, &current.body) {
                let content = match current.quoted.as_deref().and_then(quote::split) {
                    Some(split) => json!({ "contentType": "html", "content": split.replace(body) }),
                    None => json!({ "contentType": "text", "content": body }),
                };
                patch.insert("body".into(), content);
            }
        }
        if !patch.is_empty() {
            self.graph
                .patch(id, Value::Object(patch))
                .await
                .map_err(not_sent)?;
        }
        let (to, cc) = (wanted_set(&edit.to), wanted_set(&edit.cc));
        self.graph
            .send_draft(id, |draft| {
                if emails(&draft["toRecipients"]) == to && emails(&draft["ccRecipients"]) == cc {
                    Ok(())
                } else {
                    Err(OutlookError::Failed(
                        "草稿的收件人和要发的对不上，没有发送".into(),
                    ))
                }
            })
            .await?;
        Ok(())
    }
}

fn shown(recipient: &Value) -> Option<String> {
    let email = &recipient["emailAddress"];
    let address = email["address"].as_str()?;
    Some(Address::show(
        email["name"].as_str().unwrap_or_default(),
        address,
    ))
}

fn emails(list: &Value) -> std::collections::BTreeSet<String> {
    address_set(
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|recipient| recipient["emailAddress"]["address"].as_str()),
    )
}

fn wanted_set(list: &[Address]) -> std::collections::BTreeSet<String> {
    address_set(list.iter().map(|address| address.email.as_str()))
}

impl Graph {
    pub(super) async fn patch(&self, id: &str, body: Value) -> Result<Value, OutlookError> {
        self.request(
            Method::PATCH,
            self.url(&["messages", id]),
            Some(body),
            BodyFormat::Text,
        )
        .await
    }
}

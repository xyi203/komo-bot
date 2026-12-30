//! Microsoft Graph 的邮件接口：列、搜、读、写草稿、发草稿。

use reqwest::header::CONTENT_LENGTH;
use reqwest::{Method, StatusCode, Url};
use serde_json::{Value, json};

use super::OutlookError;
use super::auth::TokenSource;
use super::quote::{self, insert_before_quote};
use crate::mail::Address;

const SUMMARY_FIELDS: &str =
    "id,subject,from,toRecipients,receivedDateTime,isRead,isDraft,hasAttachments,bodyPreview";
const MESSAGE_FIELDS: &str = "id,subject,from,toRecipients,ccRecipients,bccRecipients,replyTo,receivedDateTime,isRead,isDraft,hasAttachments,body";

/// 正文要纯文本还是 HTML。
#[derive(Clone, Copy)]
pub(super) enum BodyFormat {
    Text,
    Html,
}

/// 写草稿时给的字段；`None` = 不改。
#[derive(Default)]
pub(super) struct DraftFields {
    pub to: Option<Vec<String>>,
    pub cc: Option<Vec<String>>,
    pub bcc: Option<Vec<String>>,
    pub subject: Option<String>,
    pub body: Option<String>,
}

pub(super) struct Graph {
    http: reqwest::Client,
    base: Url,
    tokens: TokenSource,
}

impl Graph {
    pub(super) fn new(http: reqwest::Client, base: Url, tokens: TokenSource) -> Self {
        Self { http, base, tokens }
    }

    pub(super) async fn list(
        &self,
        folder: &str,
        unread_only: bool,
        limit: u32,
    ) -> Result<Value, OutlookError> {
        let mut url = self.url(&["mailFolders", folder, "messages"]);
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("$select", SUMMARY_FIELDS)
                .append_pair("$top", &limit.to_string())
                .append_pair("$orderby", "receivedDateTime desc");
            if unread_only {
                // Graph 要求排序用的字段也出现在过滤条件里，而且排在最前，否则报 InefficientFilter。
                query.append_pair(
                    "$filter",
                    "receivedDateTime ge 1900-01-01T00:00:00Z and isRead eq false",
                );
            }
        }
        let page = self
            .request(Method::GET, url, None, BodyFormat::Text)
            .await?;
        Ok(summaries(&page))
    }

    pub(super) async fn search(&self, query: &str, limit: u32) -> Result<Value, OutlookError> {
        let mut url = self.url(&["messages"]);
        let clause = query.replace('\\', "\\\\").replace('"', "\\\"");
        url.query_pairs_mut()
            .append_pair("$search", &format!("\"{clause}\""))
            .append_pair("$select", SUMMARY_FIELDS)
            .append_pair("$top", &limit.to_string());
        let page = self
            .request(Method::GET, url, None, BodyFormat::Text)
            .await?;
        Ok(summaries(&page))
    }

    pub(super) async fn message(&self, id: &str) -> Result<Value, OutlookError> {
        let message = self.fetch(id, MESSAGE_FIELDS).await?;
        let mut view = summary(&message);
        view["cc"] = addresses(&message["ccRecipients"]);
        view["bcc"] = addresses(&message["bccRecipients"]);
        view["reply_to"] = addresses(&message["replyTo"]);
        view["body"] = message["body"]["content"].clone();
        if let Some(fields) = view.as_object_mut() {
            fields.remove("preview");
        }
        if message["hasAttachments"] == true {
            let mut url = self.url(&["messages", id, "attachments"]);
            url.query_pairs_mut()
                .append_pair("$select", "name,contentType,size");
            let page = self
                .request(Method::GET, url, None, BodyFormat::Text)
                .await?;
            view["attachments"] = items(&page)
                .map(|file| {
                    json!({
                        "name": file["name"],
                        "type": file["contentType"],
                        "size": file["size"],
                    })
                })
                .collect();
        }
        Ok(view)
    }

    pub(super) async fn create_draft(&self, draft: DraftFields) -> Result<Value, OutlookError> {
        let created = self
            .request(
                Method::POST,
                self.url(&["messages"]),
                Some(draft_body(draft)),
                BodyFormat::Text,
            )
            .await?;
        Ok(draft_view(&created))
    }

    /// 先让 Graph 生成带引文的回复草稿，再把正文插到引文前面。不用 `createReply` 的 `comment`：
    /// 文档没说它怎么处理换行。
    pub(super) async fn create_reply_draft(
        &self,
        id: &str,
        body: &str,
        reply_all: bool,
    ) -> Result<Value, OutlookError> {
        let action = if reply_all {
            "createReplyAll"
        } else {
            "createReply"
        };
        let created = self
            .request(
                Method::POST,
                self.url(&["messages", id, action]),
                Some(json!({})),
                BodyFormat::Html,
            )
            .await?;
        let draft_id = created["id"].as_str().unwrap_or_default();
        let quoted = created["body"]["content"].as_str().unwrap_or_default();
        let content = if created["body"]["contentType"] == "text" {
            json!({ "contentType": "text", "content": format!("{body}\n\n{quoted}") })
        } else {
            json!({ "contentType": "html", "content": insert_before_quote(body, quoted) })
        };
        let updated = self
            .request(
                Method::PATCH,
                self.url(&["messages", draft_id]),
                Some(json!({ "body": content })),
                BodyFormat::Text,
            )
            .await
            .map_err(|error| {
                error.context(&format!("回复草稿 {draft_id} 已建好，但正文没写进去"))
            })?;
        Ok(draft_view(&updated))
    }

    pub(super) async fn update_draft(
        &self,
        id: &str,
        mut draft: DraftFields,
    ) -> Result<Value, OutlookError> {
        let text = draft.body.take();
        let mut patch = draft_body(draft);
        if let Some(text) = text {
            let current = self.draft(id, "body", BodyFormat::Html).await?;
            let content = current["body"]["content"].as_str().unwrap_or_default();
            patch["body"] = match quote::split(content) {
                Some(split) if current["body"]["contentType"] != "text" => {
                    json!({ "contentType": "html", "content": split.replace(&text) })
                }
                _ => json!({ "contentType": "text", "content": text }),
            };
        }
        let updated = self.patch(id, patch).await?;
        Ok(draft_view(&updated))
    }

    /// 读一封草稿；不在了单独说。
    pub(super) async fn draft(
        &self,
        id: &str,
        fields: &str,
        format: BodyFormat,
    ) -> Result<Value, OutlookError> {
        let mut url = self.url(&["messages", id]);
        url.query_pairs_mut().append_pair("$select", fields);
        match self.answer(Method::GET, url, None, format).await? {
            (StatusCode::NOT_FOUND, _) => Err(OutlookError::Failed(
                "草稿不在了（可能已经发出或删掉）".into(),
            )),
            (_, answer) => answer,
        }
    }

    pub(super) async fn attachment_names(&self, id: &str) -> Result<Vec<String>, OutlookError> {
        let mut url = self.url(&["messages", id, "attachments"]);
        url.query_pairs_mut().append_pair("$select", "name");
        let page = self
            .request(Method::GET, url, None, BodyFormat::Text)
            .await?;
        Ok(items(&page)
            .filter_map(|file| file["name"].as_str().map(str::to_string))
            .collect())
    }

    /// 发出一封草稿。先核对它还是草稿（已经发出的那封 ID 不变，重复调用不会再发一次），
    /// 再让 `check` 看一眼刚读到的收件人。
    pub(super) async fn send_draft(
        &self,
        id: &str,
        check: impl FnOnce(&Value) -> Result<(), OutlookError>,
    ) -> Result<(), OutlookError> {
        let draft = self
            .draft(id, "id,isDraft,toRecipients,ccRecipients", BodyFormat::Text)
            .await?;
        if draft["isDraft"] != true {
            return Err(OutlookError::Failed(
                "这封不是草稿（可能已经发出），没有发送".into(),
            ));
        }
        check(&draft)?;
        self.request(
            Method::POST,
            self.url(&["messages", id, "send"]),
            None,
            BodyFormat::Text,
        )
        .await?;
        Ok(())
    }

    async fn fetch(&self, id: &str, fields: &str) -> Result<Value, OutlookError> {
        let mut url = self.url(&["messages", id]);
        url.query_pairs_mut().append_pair("$select", fields);
        self.request(Method::GET, url, None, BodyFormat::Text).await
    }

    pub(super) fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("Graph 地址是 https")
            .pop_if_empty()
            .push("me")
            .extend(segments);
        url
    }

    pub(super) async fn request(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
        format: BodyFormat,
    ) -> Result<Value, OutlookError> {
        self.answer(method, url, body, format).await?.1
    }

    /// 外层 `Err` = 没拿到响应；拿到了就连状态码一起交回。
    async fn answer(
        &self,
        method: Method,
        url: Url,
        body: Option<Value>,
        format: BodyFormat,
    ) -> Result<(StatusCode, Result<Value, OutlookError>), OutlookError> {
        let mut retried = false;
        loop {
            let token = self.tokens.access_token().await?;
            let format = match format {
                BodyFormat::Text => "text",
                BodyFormat::Html => "html",
            };
            let request = self
                .http
                .request(method.clone(), url.clone())
                .bearer_auth(token)
                .header(
                    "Prefer",
                    format!("IdType=\"ImmutableId\", outlook.body-content-type=\"{format}\""),
                );
            let request = match &body {
                Some(body) => request.json(body),
                // `/send` 没有请求体，但 Graph 要 Content-Length。
                None if method != Method::GET => request.header(CONTENT_LENGTH, 0),
                None => request,
            };
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    let sent = !error.is_connect();
                    let message = format!("连不上 Microsoft Graph：{}", error.without_url());
                    return Err(failure(&method, sent, message));
                }
            };
            let status = response.status();
            // 401 = 没执行：token 被提前吊销时换一个再试。
            if status == StatusCode::UNAUTHORIZED && !retried {
                retried = true;
                self.tokens.invalidate().await;
                continue;
            }
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let text = match response.text().await {
                Ok(text) => text,
                Err(error) => {
                    let message = format!("Microsoft Graph 的响应没收完：{}", error.without_url());
                    return Err(failure(&method, true, message));
                }
            };
            let value: Value = serde_json::from_str(&text).unwrap_or_default();
            if status.is_success() {
                return Ok((status, Ok(value)));
            }
            let mut message = format!(
                "Microsoft Graph 返回 {}：{} {}",
                status.as_u16(),
                value["error"]["code"].as_str().unwrap_or_default(),
                value["error"]["message"].as_str().unwrap_or_default(),
            );
            if let Some(seconds) = retry_after {
                message.push_str(&format!("（{seconds} 秒后再试）"));
            }
            let error = failure(&method, status.is_server_error(), message);
            return Ok((status, Err(error)));
        }
    }
}

/// 写请求到了对面却没拿到明确答复时，说不清做没做。
fn failure(method: &Method, maybe_done: bool, message: String) -> OutlookError {
    if maybe_done && *method != Method::GET {
        OutlookError::Uncertain(message)
    } else {
        OutlookError::Failed(message)
    }
}

fn draft_body(draft: DraftFields) -> Value {
    let mut body = json!({});
    for (key, list) in [
        ("toRecipients", draft.to),
        ("ccRecipients", draft.cc),
        ("bccRecipients", draft.bcc),
    ] {
        if let Some(list) = list {
            body[key] = list
                .iter()
                .map(|address| json!({ "emailAddress": { "address": address } }))
                .collect();
        }
    }
    if let Some(subject) = draft.subject {
        body["subject"] = json!(subject);
    }
    if let Some(content) = draft.body {
        body["body"] = json!({ "contentType": "text", "content": content });
    }
    body
}

pub(super) fn recipients(list: &[Address]) -> Value {
    list.iter()
        .map(|Address { name, email }| {
            let mut address = json!({ "address": email });
            if !name.is_empty() {
                address["name"] = json!(name);
            }
            json!({ "emailAddress": address })
        })
        .collect()
}

fn items(page: &Value) -> impl Iterator<Item = &Value> {
    page["value"].as_array().into_iter().flatten()
}

fn summaries(page: &Value) -> Value {
    json!({
        "messages": items(page).map(summary).collect::<Vec<_>>(),
        "more": page["@odata.nextLink"].is_string(),
    })
}

fn summary(message: &Value) -> Value {
    json!({
        "id": message["id"],
        "subject": message["subject"],
        "from": address(&message["from"]),
        "to": addresses(&message["toRecipients"]),
        "received": message["receivedDateTime"],
        "unread": message["isRead"] == false,
        "draft": message["isDraft"],
        "has_attachments": message["hasAttachments"],
        "preview": message["bodyPreview"],
    })
}

fn draft_view(message: &Value) -> Value {
    json!({
        "draft_id": message["id"],
        "to": addresses(&message["toRecipients"]),
        "cc": addresses(&message["ccRecipients"]),
        "bcc": addresses(&message["bccRecipients"]),
        "subject": message["subject"],
    })
}

fn addresses(list: &Value) -> Value {
    list.as_array().into_iter().flatten().map(address).collect()
}

/// `名字 <地址>`；没有名字或名字就是地址时只给地址。
fn address(recipient: &Value) -> Value {
    let email = &recipient["emailAddress"];
    let Some(address) = email["address"].as_str() else {
        return Value::Null;
    };
    match email["name"].as_str() {
        Some(name) if !name.is_empty() && name != address => json!(format!("{name} <{address}>")),
        _ => json!(address),
    }
}

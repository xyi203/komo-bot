//! 草稿卡片用的邮箱：读一封草稿，带着用户的改动发出去。Bot 只能写草稿（MCP 工具），发送只走这里。

mod gmail;
pub(crate) mod html;
mod mime;
#[cfg(feature = "test-support")]
pub mod test_support;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::path::Path;

use komo_kernel::protocol::config::{McpOauthClient, McpTransport};
use komo_llm::Secrets;
use serde_json::Value;

const GMAIL_MCP_HOST: &str = "gmailmcp.googleapis.com";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub from: Option<String>,
    /// `名字 <a@b>` 或 `a@b`。
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    /// 用户读的纯文本；分得开时不含引用的原邮件。
    pub body: String,
    /// 后面跟着引用的原邮件，改正文时保留。
    pub quoted: bool,
    pub attachments: Vec<String>,
    /// 正文改了会丢东西时，一句说明。
    pub body_locked: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DraftEdit {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    /// `None` = 不改。
    pub body: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum MailError {
    /// 确定没发出去。
    #[error("{0}")]
    Failed(String),
    /// 可能已经发出去了。
    #[error("结果不明：{0}")]
    Uncertain(String),
    #[error("登录已失效：{0}")]
    NeedsLogin(String),
}

/// 一个能发草稿的邮箱（[`crate::mcp::McpHub::mailbox`]）。
pub struct Mailbox {
    backend: Backend,
}

enum Backend {
    Outlook {
        client: McpOauthClient,
        tenant: String,
        credentials: std::path::PathBuf,
        secrets: Secrets,
    },
    Gmail(gmail::Account),
}

impl Mailbox {
    pub(crate) fn of(
        server: &str,
        transport: &McpTransport,
        secrets: &Secrets,
        data_dir: &Path,
    ) -> Option<Self> {
        let credentials = crate::mcp_auth::credentials_path(data_dir, server);
        let backend = match transport {
            McpTransport::Outlook { client, tenant } => Backend::Outlook {
                client: client.clone(),
                tenant: tenant.clone(),
                credentials,
                secrets: secrets.clone(),
            },
            McpTransport::Http {
                url,
                oauth: true,
                oauth_client,
                ..
            } if reqwest::Url::parse(url)
                .is_ok_and(|url| url.host_str() == Some(GMAIL_MCP_HOST)) =>
            {
                Backend::Gmail(gmail::Account::new(
                    url,
                    credentials,
                    oauth_client.clone(),
                    secrets.clone(),
                ))
            }
            _ => return None,
        };
        Some(Self { backend })
    }

    /// `"Outlook"` 或 `"Gmail"`。
    pub fn app(&self) -> &'static str {
        match self.backend {
            Backend::Outlook { .. } => "Outlook",
            Backend::Gmail(_) => "Gmail",
        }
    }

    pub async fn draft(&self, id: &str) -> Result<Draft, MailError> {
        let id = checked_id(id)?;
        match &self.backend {
            Backend::Outlook {
                client,
                tenant,
                credentials,
                secrets,
            } => {
                crate::outlook::mailbox(client, tenant, credentials.clone(), secrets)?
                    .read(id)
                    .await
            }
            Backend::Gmail(account) => account.open().await?.draft(id).await,
        }
    }

    pub async fn send(&self, id: &str, edit: &DraftEdit) -> Result<(), MailError> {
        let id = checked_id(id)?;
        let edit = Edit::check(edit)?;
        match &self.backend {
            Backend::Outlook {
                client,
                tenant,
                credentials,
                secrets,
            } => {
                crate::outlook::mailbox(client, tenant, credentials.clone(), secrets)?
                    .send(id, &edit)
                    .await
            }
            Backend::Gmail(account) => account.open().await?.send(id, &edit).await,
        }
    }
}

/// MCP 工具 `server_tool` 的成功结果（rmcp `CallToolResult` 的 JSON）里新建或改过的草稿 ID。
pub fn draft_id(server_tool: &str, result: &Value) -> Option<String> {
    if !matches!(
        server_tool,
        "create_draft" | "create_reply_draft" | "update_draft"
    ) || result["isError"] == true
    {
        return None;
    }
    let parsed;
    let body = match &result["structuredContent"] {
        Value::Null => {
            let text = result["content"]
                .as_array()?
                .iter()
                .find_map(|block| block["text"].as_str())?;
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        structured => structured,
    };
    ["draft_id", "id"]
        .iter()
        .find_map(|key| body[*key].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// 空的、`.`、`..` 拼进地址会落到别的接口上。
fn checked_id(id: &str) -> Result<&str, MailError> {
    if matches!(id.trim(), "" | "." | "..") {
        return Err(MailError::Failed("草稿 ID 不对".into()));
    }
    Ok(id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    pub name: String,
    pub email: String,
}

impl Address {
    /// 认 `名字 <a@b>` 与 `a@b`。
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (name, email) = match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
            Some((name, email)) => (name.trim().trim_matches('"').trim(), email.trim()),
            None => ("", text),
        };
        let (local, domain) = email.rsplit_once('@')?;
        let bad = |c: char| c.is_whitespace() || c.is_control() || "<>(),;:\"\\[]".contains(c);
        if local.is_empty() || domain.is_empty() || email.contains(bad) {
            return None;
        }
        Some(Self {
            name: name.to_string(),
            email: email.to_string(),
        })
    }

    pub(crate) fn show(name: &str, email: &str) -> String {
        if name.is_empty() || name == email {
            email.to_string()
        } else {
            format!("{name} <{email}>")
        }
    }
}

/// 收件人按地址集合比较，名字和顺序不算改动。
pub(crate) fn address_set<'a>(emails: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    emails.into_iter().map(str::to_lowercase).collect()
}

/// 查过的 [`DraftEdit`]：能安全写进邮件头。
pub(crate) struct Edit {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub body: Option<String>,
}

impl Edit {
    fn check(edit: &DraftEdit) -> Result<Self, MailError> {
        let control = |text: &str| text.chars().any(|c| c.is_control() && c != '\t');
        let list = |list: &[String]| {
            list.iter()
                .filter(|item| !item.trim().is_empty() || control(item))
                .map(|item| {
                    Address::parse(item)
                        .filter(|_| !control(item))
                        .ok_or_else(|| MailError::Failed("有收件人地址写得不对，没有发送".into()))
                })
                .collect::<Result<Vec<_>, _>>()
        };
        if control(&edit.subject) {
            return Err(MailError::Failed("主题里不能有换行，没有发送".into()));
        }
        Ok(Self {
            to: list(&edit.to)?,
            cc: list(&edit.cc)?,
            subject: edit.subject.clone(),
            body: edit.body.clone(),
        })
    }
}

/// 正文是不是实质上没变：只差换行写法和结尾空白。
pub(crate) fn same_text(a: &str, b: &str) -> bool {
    let normal = |text: &str| text.replace("\r\n", "\n").trim_end().to_string();
    normal(a) == normal(b)
}

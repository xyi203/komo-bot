//! 把 rmcp 的报错变成人看得懂的原因（docs/mcp.md §2.6）：挑出种类、HTTP 状态和服务方的原话，
//! 不把类型名和整段响应正文摆给人看。

use std::error::Error;

use komo_kernel::protocol::http::{McpIssue, McpIssueKind};
use rmcp::service::{ClientInitializeError, ServiceError};
use rmcp::transport::DynamicTransportError;
use rmcp::transport::streamable_http_client::StreamableHttpError;

/// 原话最多留这么多字符。
const MAX_REASON: usize = 400;

pub(crate) fn issue(kind: McpIssueKind, reason: Option<&str>) -> McpIssue {
    McpIssue {
        kind,
        status: None,
        reason: reason.and_then(tidy),
        link: reason.and_then(first_link),
    }
}

pub(crate) fn from_handshake(error: &ClientInitializeError) -> McpIssue {
    match error {
        ClientInitializeError::TransportError { error, .. } => from_transport(error),
        ClientInitializeError::JsonRpcError(error) => {
            issue(McpIssueKind::Other, Some(&error.message))
        }
        other => issue(McpIssueKind::Other, Some(&reason(other))),
    }
}

pub(crate) fn from_service(error: &ServiceError) -> McpIssue {
    match error {
        ServiceError::TransportSend(error) => from_transport(error),
        ServiceError::McpError(error) => issue(McpIssueKind::Other, Some(&error.message)),
        other => issue(McpIssueKind::Other, Some(&reason(other))),
    }
}

fn from_transport(error: &DynamicTransportError) -> McpIssue {
    let mut source: Option<&(dyn Error + 'static)> = Some(error.error.as_ref());
    while let Some(current) = source {
        if let Some(http) = current.downcast_ref::<StreamableHttpError<reqwest::Error>>() {
            return from_http(http);
        }
        source = current.source();
    }
    issue(McpIssueKind::Other, Some(&reason(error.error.as_ref())))
}

fn from_http(error: &StreamableHttpError<reqwest::Error>) -> McpIssue {
    match error {
        StreamableHttpError::Client(error) if error.is_timeout() => {
            issue(McpIssueKind::Timeout, None)
        }
        StreamableHttpError::Client(error) => {
            issue(McpIssueKind::Unreachable, Some(&deepest(error)))
        }
        StreamableHttpError::Auth(error) => issue(McpIssueKind::Auth, Some(&reason(error))),
        StreamableHttpError::InsufficientScope(_) => McpIssue {
            status: Some(403),
            ..issue(McpIssueKind::Forbidden, Some("insufficient scope"))
        },
        StreamableHttpError::UnexpectedServerResponse(text) => {
            from_response(text).unwrap_or_else(|| issue(McpIssueKind::Other, Some(text)))
        }
        other => {
            let text = reason(other);
            from_response(&text).unwrap_or_else(|| issue(McpIssueKind::Other, Some(&text)))
        }
    }
}

/// rmcp 的 "HTTP 403 Forbidden: <正文>"。
fn from_response(text: &str) -> Option<McpIssue> {
    let rest = text.strip_prefix("HTTP ")?;
    let status: u16 = rest.get(..3)?.parse().ok()?;
    let body = rest.split_once(": ").map_or("", |(_, body)| body);
    let kind = if status == 403 {
        McpIssueKind::Forbidden
    } else {
        McpIssueKind::Http
    };
    Some(McpIssue {
        status: Some(status),
        ..issue(kind, said(body).as_deref())
    })
}

/// 响应正文里给人看的那句话。没有就是没有：工具清单、网页、截断的 JSON 都不算。
fn said(body: &str) -> Option<String> {
    let body = body.trim();
    if body.is_empty() || body.starts_with('<') {
        return None;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return (!body.starts_with(['{', '['])).then(|| body.to_string());
    };
    let value = value.get(0).unwrap_or(&value);
    if let Some(text) = [
        "/error/message",
        "/error_description",
        "/message",
        "/detail",
        "/error",
    ]
    .iter()
    .find_map(|path| value.pointer(path)?.as_str())
    {
        return Some(text.to_string());
    }
    let result = value.get("result").unwrap_or(value);
    if result.get("isError") != Some(&serde_json::Value::Bool(true)) {
        return None;
    }
    let texts: Vec<&str> = result
        .get("content")?
        .as_array()?
        .iter()
        .filter_map(|part| part.get("text")?.as_str())
        .collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// 一个错误说成一句话：它自己的话，加上最底下那层的原因（中间几层多是"发送请求出错"）。
pub fn reason(error: &(dyn Error + 'static)) -> String {
    let top = error.to_string();
    let bottom = deepest(error);
    if top.contains(&bottom) {
        top
    } else {
        format!("{top}: {bottom}")
    }
}

fn deepest(error: &(dyn Error + 'static)) -> String {
    let mut current = error;
    while let Some(source) = current.source() {
        current = source;
    }
    current.to_string()
}

fn tidy(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    Some(match text.char_indices().nth(MAX_REASON) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    })
}

fn first_link(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    let link = text[start..]
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\'))
        .next()?
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '。', '，']);
    (link.len() > "https://".len()).then(|| link.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_403_with_a_tool_list_says_nothing_and_leaks_nothing() {
        let got = from_response(
            r#"HTTP 403 Forbidden: {"id":1,"jsonrpc":"2.0","result":{"tools":[{"name":"a","description":"see https://x.test"}]}}"#,
        )
        .unwrap();
        assert_eq!(got.kind, McpIssueKind::Forbidden);
        assert_eq!(
            (got.status, &got.reason, &got.link),
            (Some(403), &None, &None)
        );
        // 正文太长被截断的也一样
        let cut = from_response(r#"HTTP 403 Forbidden: {"id":1,"result":{"tools":[{"na"#).unwrap();
        assert_eq!(cut.reason, None);
        assert!(cut.to_string().contains("没启用"), "{cut}");
    }

    #[test]
    fn a_failed_tool_result_gives_the_reason_and_the_link() {
        let got = from_response(
            r#"HTTP 403 Forbidden: {"id":2,"result":{"isError":true,"content":[{"type":"text","text":"API is disabled.\nEnable it by visiting https://console.test/apis?project=1. Then retry."}]}}"#,
        )
        .unwrap();
        assert_eq!(
            got.reason.as_deref(),
            Some(
                "API is disabled. Enable it by visiting https://console.test/apis?project=1. Then retry."
            )
        );
        assert_eq!(
            got.link.as_deref(),
            Some("https://console.test/apis?project=1")
        );
    }

    #[test]
    fn common_error_bodies_are_reduced_to_their_message() {
        for (body, want) in [
            (r#"{"error":{"code":500,"message":"boom"}}"#, Some("boom")),
            (r#"[{"error":{"message":"boom"}}]"#, Some("boom")),
            (
                r#"{"error":"bad","error_description":"boom"}"#,
                Some("boom"),
            ),
            (r#"{"error":"boom"}"#, Some("boom")),
            ("boom", Some("boom")),
            ("<html><body>Bad gateway</body></html>", None),
            ("", None),
        ] {
            assert_eq!(said(body).as_deref(), want, "{body}");
        }
        let got = from_response("HTTP 502 Bad Gateway: ").unwrap();
        assert_eq!(got.to_string(), "服务器返回错误（HTTP 502）");
    }

    #[test]
    fn a_long_reason_is_cut_but_keeps_its_link() {
        let text = format!("{} https://a.test/x", "长".repeat(MAX_REASON));
        let got = issue(McpIssueKind::Other, Some(&text));
        assert_eq!(got.reason.unwrap().chars().count(), MAX_REASON + 1);
        assert_eq!(got.link.as_deref(), Some("https://a.test/x"));
    }
}

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use komo_kernel::protocol::config::McpServerConfig;
use serde_json::{Value, json};

use super::*;

#[derive(Clone)]
struct Seen {
    method: Method,
    path: String,
    query: String,
    body: String,
    authorization: String,
}

type Answer = dyn Fn(&Seen, usize) -> (u16, Value) + Send + Sync;

#[derive(Clone)]
struct Fake {
    seen: Arc<Mutex<Vec<Seen>>>,
    answer: Arc<Answer>,
}

/// Google 的登录服务与 Gmail 是同一个假服务。
struct Google {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    dir: tempfile::TempDir,
}

const DRAFT: &str = "/gmail/v1/users/me/drafts/d1";
const SEND: &str = "/gmail/v1/users/me/drafts/send";

impl Google {
    /// `api` 回答 Gmail 的请求，第二个参数是"这是第几次打这个方法 + 路径"。
    async fn start(api: impl Fn(&Seen, usize) -> (u16, Value) + Send + Sync + 'static) -> Self {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let issuer = base.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake {
            seen: Arc::clone(&seen),
            answer: Arc::new(move |request, nth| match request.path.as_str() {
                "/.well-known/oauth-authorization-server" => (
                    200,
                    json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": format!("{issuer}/token"),
                        "response_types_supported": ["code"],
                        "code_challenge_methods_supported": ["S256"],
                    }),
                ),
                "/token" => (
                    200,
                    json!({ "access_token": "second", "token_type": "Bearer", "expires_in": 3600 }),
                ),
                path if path.starts_with("/gmail/") => api(request, nth),
                _ => (404, Value::Null),
            }),
        };
        let app = Router::new().fallback(handle).with_state(fake);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let google = Self { base, seen, dir };
        google.sign_in(Some("refresh"));
        google
    }

    fn sign_in(&self, refresh: Option<&str>) {
        let now = jiff::Timestamp::now().as_second();
        let mut token =
            json!({ "access_token": "first", "token_type": "Bearer", "expires_in": 3600 });
        if let Some(refresh) = refresh {
            token["refresh_token"] = json!(refresh);
        }
        let stored = json!({
            "client_id": "app", "token_response": token, "granted_scopes": [],
            "token_received_at": now, "issuer": self.base,
        });
        std::fs::write(self.credentials(), stored.to_string()).unwrap();
    }

    fn credentials(&self) -> std::path::PathBuf {
        self.dir.path().join("credentials.json")
    }

    fn mailbox(&self) -> Mailbox {
        let mut account = gmail::Account::new(
            "http://unused.invalid",
            self.credentials(),
            None,
            Secrets::new(),
        );
        account.endpoints = gmail::Endpoints {
            api: format!("{}/gmail/v1", self.base).parse().unwrap(),
            resource: format!("{}/mcp", self.base),
        };
        Mailbox {
            backend: Backend::Gmail(account),
        }
    }

    fn requests(&self, method: &str, path: &str) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter(|s| s.method == method && s.path == path)
            .cloned()
            .collect()
    }

    /// 发出去的那封：原文和 threadId。
    fn sent(&self) -> (String, Value) {
        let sends = self.requests("POST", SEND);
        assert_eq!(sends.len(), 1);
        let body: Value = serde_json::from_str(&sends[0].body).unwrap();
        assert_eq!(body["id"], "d1");
        let raw = body["message"]["raw"].as_str().unwrap();
        (
            String::from_utf8(URL_SAFE.decode(raw).unwrap()).unwrap(),
            body["message"]["threadId"].clone(),
        )
    }
}

async fn handle(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, [(&'static str, &'static str); 1], String) {
    let request = Seen {
        method,
        path: uri.path().to_string(),
        query: uri.query().unwrap_or_default().to_string(),
        body: String::from_utf8_lossy(&body).into_owned(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    };
    let nth = {
        let mut seen = fake.seen.lock().unwrap();
        let nth = seen
            .iter()
            .filter(|s| s.method == request.method && s.path == request.path)
            .count();
        seen.push(request.clone());
        nth
    };
    let (status, value) = (fake.answer)(&request, nth);
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        value.to_string(),
    )
}

/// 一封草稿的 Gmail：发送回 `send_status`。
async fn gmail_with(raw: &'static str, send_status: u16) -> Google {
    Google::start(move |request, _| match request.path.as_str() {
        DRAFT => (
            200,
            json!({ "id": "d1", "message": { "id": "m9", "threadId": "t1", "raw": URL_SAFE.encode(raw) } }),
        ),
        SEND => (send_status, json!({ "id": "m10" })),
        "/gmail/v1/users/me/profile" => (200, json!({ "emailAddress": "me@gmail.com" })),
        _ => (404, Value::Null),
    })
    .await
}

const REPLY: &str = "MIME-Version: 1.0\r\n\
To: =?UTF-8?B?5bCP546L?= <wang@x.com>\r\n\
Cc: bo@x.com\r\n\
Bcc: hidden@x.com\r\n\
Subject: =?UTF-8?B?5oql5Lu3?=\r\n\
In-Reply-To: <abc@x.com>\r\n\
References: <abc@x.com>\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
=E5=A5=BD=E7=9A=84\r\n\
\r\n\
On Tue, Ann <a@x.com> wrote:\r\n\
> hi\r\n";

const ATTACHED: &str = "From: Me <me@x.com>\r\n\
To: ann@x.com\r\n\
Subject: files\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=inner\r\n\
\r\n\
--inner\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
see file\r\n\
--inner\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<div dir=\"ltr\">see file</div>\r\n\
--inner--\r\n\
--outer\r\n\
Content-Type: application/pdf; name=\"a.pdf\"\r\n\
Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0x\r\n\
--outer--\r\n";

fn alternative(html: &str) -> &'static str {
    format!(
        "To: a@x.com\r\nSubject: s\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nhello\r\n--b\r\nContent-Type: text/html\r\n\r\n{html}\r\n--b--\r\n"
    )
    .leak()
}

fn edit(to: &[&str], cc: &[&str], subject: &str, body: Option<&str>) -> DraftEdit {
    let list = |list: &[&str]| list.iter().map(ToString::to_string).collect();
    DraftEdit {
        to: list(to),
        cc: list(cc),
        subject: subject.into(),
        body: body.map(str::to_string),
    }
}

#[tokio::test]
async fn a_gmail_draft_reads_and_sends_unchanged_byte_for_byte() {
    let google = gmail_with(REPLY, 200).await;
    let mail = google.mailbox();

    let draft = mail.draft("d1").await.unwrap();
    assert_eq!(
        draft,
        Draft {
            from: Some("me@gmail.com".into()),
            to: vec!["小王 <wang@x.com>".into()],
            cc: vec!["bo@x.com".into()],
            bcc: vec!["hidden@x.com".into()],
            subject: "报价".into(),
            body: "好的".into(),
            quoted: true,
            attachments: vec![],
            body_locked: None,
        }
    );
    assert_eq!(google.requests("GET", DRAFT)[0].query, "format=raw");

    let same = edit(&["小王 <wang@x.com>"], &["bo@x.com"], "报价", Some("好的"));
    mail.send("d1", &same).await.unwrap();
    let (raw, thread) = google.sent();
    assert_eq!(raw, REPLY);
    assert_eq!(thread, "t1");
}

#[tokio::test]
async fn gmail_edits_rewrite_headers_and_body_but_keep_the_thread_and_quote() {
    let google = gmail_with(REPLY, 200).await;
    let mail = google.mailbox();

    mail.send(
        "d1",
        &edit(
            &["张三 <zhang@x.com>"],
            &[],
            "新的报价单",
            Some("改过的正文"),
        ),
    )
    .await
    .unwrap();

    let (raw, thread) = google.sent();
    assert_eq!(thread, "t1");
    assert!(raw.is_ascii(), "{raw}");
    for kept in [
        "In-Reply-To: <abc@x.com>",
        "References: <abc@x.com>",
        "Bcc: hidden@x.com",
    ] {
        assert!(raw.contains(kept), "{raw}");
    }
    assert!(
        !raw.contains("\nCc:") && !raw.contains("quoted-printable"),
        "{raw}"
    );
    let part = mime::Part::parse(raw.as_bytes());
    assert_eq!(part.addresses("to"), ["张三 <zhang@x.com>"]);
    assert_eq!(part.subject(), "新的报价单");
    let content = part.content();
    assert_eq!(content.body, "改过的正文");
    assert_eq!(content.quote.unwrap(), "On Tue, Ann <a@x.com> wrote:\n> hi");
}

#[tokio::test]
async fn attachments_lock_the_body_and_survive_a_header_edit() {
    let google = gmail_with(ATTACHED, 200).await;
    let mail = google.mailbox();

    let draft = mail.draft("d1").await.unwrap();
    assert_eq!(draft.from.as_deref(), Some("Me <me@x.com>"));
    assert_eq!(draft.body, "see file");
    assert_eq!(draft.attachments, ["a.pdf"]);
    assert!(draft.body_locked.unwrap().contains("附件"));

    let refused = mail
        .send("d1", &edit(&["ann@x.com"], &[], "files", Some("new")))
        .await
        .unwrap_err();
    assert!(matches!(refused, MailError::Failed(_)), "{refused}");
    assert!(google.requests("POST", SEND).is_empty());

    mail.send("d1", &edit(&["cy@x.com"], &["ann@x.com"], "files", None))
        .await
        .unwrap();
    let (raw, _) = google.sent();
    let body = |raw: &str| raw.split_once("\r\n\r\n").unwrap().1.to_string();
    assert_eq!(body(&raw), body(ATTACHED));
    assert!(raw.contains("To: cy@x.com\r\n") && raw.contains("Cc: ann@x.com\r\n"));
}

#[tokio::test]
async fn an_html_mirror_is_editable_and_formatting_is_not() {
    for (html, locked) in [
        ("<div dir=\"ltr\">hello</div>", false),
        ("<div><b>hello</b></div>", true),
        ("<div>hello and more</div>", true),
    ] {
        let google = gmail_with(alternative(html), 200).await;
        let draft = google.mailbox().draft("d1").await.unwrap();
        assert_eq!(draft.body_locked.is_some(), locked, "{html}");
    }
    let html_only = "To: a@x.com\r\nContent-Type: text/html\r\n\r\n<p>一</p><p>二</p>";
    let draft = gmail_with(html_only, 200)
        .await
        .mailbox()
        .draft("d1")
        .await
        .unwrap();
    assert_eq!(draft.body, "一\n二");
    assert!(draft.body_locked.unwrap().contains("格式"));
}

#[tokio::test]
async fn header_injection_is_rejected_before_any_request() {
    let google = gmail_with(REPLY, 200).await;
    let mail = google.mailbox();
    for bad in [
        edit(&["a@x.com\r\nBcc: evil@x.com"], &[], "s", None),
        edit(&["a@x.com"], &["N\n <b@x.com>"], "s", None),
        edit(&["a@x.com"], &[], "s\r\nBcc: evil@x.com", None),
        edit(&["a@x.com, b@x.com"], &[], "s", None),
        edit(&["\n"], &[], "s", None),
    ] {
        let error = mail.send("d1", &bad).await.unwrap_err();
        assert!(matches!(error, MailError::Failed(_)), "{error}");
    }
    assert!(google.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gmail_refusals_and_unclear_sends_are_told_apart() {
    let same = edit(&["wang@x.com"], &["bo@x.com"], "报价", None);
    for (status, unclear) in [(503, true), (400, false), (404, false)] {
        let google = gmail_with(REPLY, status).await;
        let error = google.mailbox().send("d1", &same).await.unwrap_err();
        assert_eq!(matches!(error, MailError::Uncertain(_)), unclear, "{error}");
    }

    let disabled = Google::start(|_, _| {
        (
            403,
            json!({ "error": { "errors": [{ "reason": "accessNotConfigured" }] } }),
        )
    })
    .await;
    let error = disabled.mailbox().draft("d1").await.unwrap_err();
    assert!(error.to_string().contains("启用 Gmail API"), "{error}");

    let gone = Google::start(|_, _| (404, Value::Null)).await;
    let error = gone.mailbox().draft("d1").await.unwrap_err();
    assert!(error.to_string().contains("草稿不在了"), "{error}");
}

#[tokio::test]
async fn a_401_refreshes_once_and_then_asks_to_sign_in() {
    let google = Google::start(|_, nth| match nth {
        0 => (401, Value::Null),
        _ => (
            200,
            json!({ "message": { "raw": URL_SAFE.encode("From: a@x.com\r\n\r\nhi") } }),
        ),
    })
    .await;
    google.mailbox().draft("d1").await.unwrap();
    let calls = google.requests("GET", DRAFT);
    assert_eq!(calls[0].authorization, "Bearer first");
    assert_eq!(calls[1].authorization, "Bearer second");

    let dead = Google::start(|_, _| (401, Value::Null)).await;
    let error = dead.mailbox().draft("d1").await.unwrap_err();
    assert!(matches!(error, MailError::NeedsLogin(_)), "{error}");
    assert_eq!(dead.requests("GET", DRAFT).len(), 2);

    let no_refresh = Google::start(|_, _| (401, Value::Null)).await;
    no_refresh.sign_in(None);
    let error = no_refresh.mailbox().draft("d1").await.unwrap_err();
    assert!(matches!(error, MailError::NeedsLogin(_)), "{error}");

    std::fs::remove_file(no_refresh.credentials()).unwrap();
    let error = no_refresh.mailbox().draft("d1").await.unwrap_err();
    assert!(matches!(error, MailError::NeedsLogin(_)), "{error}");
}

#[tokio::test]
async fn only_outlook_and_googles_gmail_server_are_mailboxes() {
    let dir = tempfile::tempdir().unwrap();
    let http = |url: &str, oauth: bool, enabled: bool| {
        let transport = McpTransport::Http {
            url: url.into(),
            bearer_token_env: None,
            oauth,
            oauth_client: None,
            oauth_scopes: vec![],
        };
        serde_json::from_value::<McpServerConfig>(
            json!({ "transport": transport, "enabled": enabled }),
        )
        .unwrap()
    };
    let gmail = "https://gmailmcp.googleapis.com/mcp/v1";
    let servers = [
        ("mail", http(gmail, true, true)),
        ("off", http(gmail, true, false)),
        ("token", http(gmail, false, false)),
        (
            "other",
            http("https://gmailmcp.example.com/mcp", true, false),
        ),
    ]
    .into_iter()
    .map(|(name, config)| (name.to_string(), config))
    .collect();
    let hub = crate::mcp::McpHub::start(&servers, &Secrets::new(), dir.path());

    let mailbox = hub.mailbox("mail").unwrap();
    assert_eq!(mailbox.app(), "Gmail");
    for name in ["off", "token", "other", "missing"] {
        assert!(hub.mailbox(name).is_none(), "{name}");
    }
    // 要能在 Gateway 的 handler 里 await。
    fn send<T: Send>(_: &T) {}
    send(&mailbox.draft("d1"));
    send(&mailbox.send("d1", &DraftEdit::default()));
}

#[test]
fn draft_ids_come_from_the_draft_tools_only() {
    let structured = |body: Value| json!({ "content": [], "structuredContent": body });
    let text = |body: &str| json!({ "content": [{ "type": "text", "text": body }] });
    let outlook = structured(json!({ "draft_id": "d1" }));
    assert_eq!(
        draft_id("create_reply_draft", &outlook).as_deref(),
        Some("d1")
    );
    let gmail = structured(json!({ "id": "r9" }));
    assert_eq!(draft_id("update_draft", &gmail).as_deref(), Some("r9"));
    assert_eq!(
        draft_id("create_draft", &text(r#"{"id":"r1"}"#)).as_deref(),
        Some("r1")
    );
    assert_eq!(draft_id("get_message", &gmail), None);
    assert_eq!(draft_id("create_draft", &text("boom")), None);
    let mut failed = gmail.clone();
    failed["isError"] = json!(true);
    assert_eq!(draft_id("create_draft", &failed), None);
    assert_eq!(draft_id("create_draft", &Value::Null), None);
}

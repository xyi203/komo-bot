use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use rmcp::ServiceError;
use serde_json::{Value, json};

use super::*;
use crate::mail::MailError;

#[derive(Clone, Debug)]
struct Seen {
    method: Method,
    path: String,
    query: Vec<(String, String)>,
    form: Vec<(String, String)>,
    json: Value,
    authorization: String,
    prefer: String,
    has_length: bool,
}

impl Seen {
    fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path == path
    }
    fn query(&self, key: &str) -> Option<&str> {
        find(&self.query, key)
    }
    fn form(&self, key: &str) -> Option<&str> {
        find(&self.form, key)
    }
}

fn find<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn pairs(encoded: &str) -> Vec<(String, String)> {
    Url::parse(&format!("http://x/?{encoded}"))
        .unwrap()
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

type Answer = dyn Fn(&Seen, usize) -> (u16, Value) + Send + Sync;

#[derive(Clone)]
struct Fake {
    seen: Arc<Mutex<Vec<Seen>>>,
    answer: Arc<Answer>,
}

/// 登录服务与 Graph 是同一个假服务：登录在 `/login`，Graph 在 `/graph`。
struct Microsoft {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    dir: tempfile::TempDir,
}

impl Microsoft {
    /// `answer` 收到请求与"这是第几次打这个方法 + 路径"（从 0 数）。
    async fn start(answer: impl Fn(&Seen, usize) -> (u16, Value) + Send + Sync + 'static) -> Self {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake {
            seen: Arc::clone(&seen),
            answer: Arc::new(answer),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(handle).with_state(fake);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base,
            seen,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints {
            login: Url::parse(&format!("{}/login", self.base)).unwrap(),
            graph: Url::parse(&format!("{}/graph", self.base)).unwrap(),
        }
    }

    fn credentials(&self) -> PathBuf {
        self.dir.path().join("credentials.json")
    }

    fn begin(&self, client: RegisteredClient) -> Login {
        let login = self.endpoints().login;
        Login::begin_at(login, client, PERSONAL_TENANT, self.credentials(), REDIRECT).unwrap()
    }

    async fn sign_in(&self) -> Result<(), OutlookError> {
        self.begin(app(None)).complete("the-code").await
    }

    fn server(&self, client: RegisteredClient) -> OutlookServer {
        let Endpoints { login, graph } = self.endpoints();
        let http = http_client().unwrap();
        let tokens = TokenSource::new(
            http.clone(),
            login,
            client,
            PERSONAL_TENANT,
            self.credentials(),
        );
        OutlookServer {
            graph: Graph::new(http, graph, tokens),
        }
    }

    async fn signed_in(&self) -> OutlookServer {
        self.sign_in().await.unwrap();
        self.server(app(None))
    }

    fn requests(&self, method: &str, path: &str) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter(|s| s.is(method, path))
            .cloned()
            .collect()
    }
}

fn app(secret: Option<&str>) -> RegisteredClient {
    RegisteredClient {
        id: "app".into(),
        secret: secret.map(str::to_string),
    }
}

async fn handle(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let text = String::from_utf8_lossy(&body).into_owned();
    let request = Seen {
        method,
        path: uri.path().to_string(),
        query: pairs(uri.query().unwrap_or_default()),
        form: pairs(&text),
        json: serde_json::from_str(&text).unwrap_or_default(),
        authorization: header("authorization"),
        prefer: header("prefer"),
        has_length: headers.contains_key("content-length"),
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
    let body = if value.is_null() {
        String::new()
    } else {
        value.to_string()
    };
    (StatusCode::from_u16(status).unwrap(), body)
}

const TOKEN: &str = "/login/consumers/oauth2/v2.0/token";
const REDIRECT: &str = "https://komo.example.com/v1/mcp/outlook/oauth/callback";

/// 换码与刷新都给新 token 的登录服务；不是登录请求时 `None`。
fn sign_in_answer(request: &Seen, nth: usize) -> Option<(u16, Value)> {
    request.is("POST", TOKEN).then(|| {
        (
            200,
            json!({
                "access_token": format!("access-{nth}"),
                "refresh_token": format!("refresh-{nth}"),
                "expires_in": 3600,
            }),
        )
    })
}

/// 登录照常，Graph 的请求交给 `graph`。
async fn mailbox(
    graph: impl Fn(&Seen, usize) -> (u16, Value) + Send + Sync + 'static,
) -> Microsoft {
    Microsoft::start(move |request, nth| {
        sign_in_answer(request, nth).unwrap_or_else(|| graph(request, nth))
    })
    .await
}

fn draft(is_draft: bool) -> Value {
    json!({
        "id": "d1", "subject": "报价", "isDraft": is_draft,
        "toRecipients": [{ "emailAddress": { "name": "Ann", "address": "ann@example.com" } }],
    })
}

#[tokio::test]
async fn signing_in_redeems_the_code_with_pkce_and_stores_only_the_refresh_token() {
    let fake = mailbox(|_, _| (200, Value::Null)).await;
    let login = fake.begin(app(None));
    let url = Url::parse(&login.authorization_url).unwrap();
    let asked: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    assert_eq!(url.path(), "/login/consumers/oauth2/v2.0/authorize");
    assert_eq!(find(&asked, "redirect_uri"), Some(REDIRECT));
    assert_eq!(find(&asked, "state"), Some(login.state.as_str()));
    let scope = find(&asked, "scope").unwrap();
    assert!(scope.contains("offline_access"), "{scope}");
    assert!(scope.contains("Mail.ReadWrite") && scope.contains("Mail.Send"));

    login.complete("the-code").await.unwrap();

    let sent = &fake.requests("POST", TOKEN)[0];
    assert_eq!(sent.form("code"), Some("the-code"));
    assert_eq!(sent.form("redirect_uri"), Some(REDIRECT));
    assert_eq!(sent.form("client_secret"), None, "公开客户端不能带 secret");
    let challenge = komo_kernel::pkce::s256_challenge(sent.form("code_verifier").unwrap());
    assert_eq!(find(&asked, "code_challenge"), Some(challenge.as_str()));
    let stored = std::fs::read_to_string(fake.credentials()).unwrap();
    assert!(
        stored.contains("refresh-0") && !stored.contains("access-"),
        "{stored}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fake.credentials())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[tokio::test]
async fn a_refused_code_saves_nothing_and_says_why() {
    let fake = Microsoft::start(|_, _| {
        (
            400,
            json!({ "error": "invalid_grant", "error_description": "AADSTS70008: expired. Trace ID: 1" }),
        )
    })
    .await;

    let error = fake.sign_in().await.unwrap_err().to_string();

    assert!(error.contains("AADSTS70008: expired."), "{error}");
    assert!(!error.contains("Trace ID"), "{error}");
    assert!(!fake.credentials().exists());
}

#[tokio::test]
async fn a_client_with_a_secret_sends_it_when_signing_in_and_refreshing() {
    let fake = mailbox(|_, _| (200, json!({ "value": [] }))).await;
    fake.begin(app(Some("s3cret"))).complete("c").await.unwrap();
    let server = fake.server(app(Some("s3cret")));
    server.run("list_messages", json!({})).await.unwrap();

    let tokens = fake.requests("POST", TOKEN);
    assert_eq!(tokens.len(), 2);
    assert!(
        tokens
            .iter()
            .all(|t| t.form("client_secret") == Some("s3cret"))
    );
    assert!(
        !std::fs::read_to_string(fake.credentials())
            .unwrap()
            .contains("s3cret")
    );
}

#[tokio::test]
async fn a_sign_in_for_another_app_does_not_count() {
    let fake = mailbox(|_, _| (200, Value::Null)).await;
    fake.sign_in().await.unwrap();
    let tokens = |id: &str, tenant: &str| {
        let client = RegisteredClient {
            id: id.into(),
            secret: None,
        };
        let http = http_client().unwrap();
        TokenSource::new(
            http,
            fake.endpoints().login,
            client,
            tenant,
            fake.credentials(),
        )
    };
    assert!(tokens("app", PERSONAL_TENANT).signed_in().unwrap());
    assert!(!tokens("other", PERSONAL_TENANT).signed_in().unwrap());
    assert!(!tokens("app", "organizations").signed_in().unwrap());
}

#[tokio::test]
async fn the_access_token_is_reused_and_the_rotated_refresh_token_is_kept() {
    let fake = mailbox(|_, _| (200, json!({ "value": [] }))).await;
    let server = fake.signed_in().await;

    for _ in 0..2 {
        server.run("list_messages", json!({})).await.unwrap();
    }

    let tokens = fake.requests("POST", TOKEN);
    assert_eq!(tokens.len(), 2, "登录一次、刷新一次");
    assert_eq!(tokens[1].form("refresh_token"), Some("refresh-0"));
    assert!(
        std::fs::read_to_string(fake.credentials())
            .unwrap()
            .contains("refresh-1")
    );
}

#[tokio::test]
async fn a_revoked_token_is_replaced_once() {
    let fake = mailbox(|_, nth| match nth {
        0 => (
            401,
            json!({ "error": { "code": "InvalidAuthenticationToken" } }),
        ),
        _ => (200, json!({ "value": [] })),
    })
    .await;
    let server = fake.signed_in().await;

    server.run("list_messages", json!({})).await.unwrap();

    let calls = fake.requests("GET", "/graph/me/mailFolders/inbox/messages");
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].authorization, calls[1].authorization);
}

#[tokio::test]
async fn only_a_dead_sign_in_asks_to_sign_in_again() {
    for (code, dead) in [("invalid_grant", true), ("temporarily_unavailable", false)] {
        let fake = Microsoft::start(move |request, nth| {
            if request.form("grant_type") == Some("refresh_token") {
                return (400, json!({ "error": code }));
            }
            sign_in_answer(request, nth).unwrap()
        })
        .await;
        let server = fake.signed_in().await;
        let error = server.run("list_messages", json!({})).await.unwrap_err();
        assert_eq!(
            matches!(error, OutlookError::NeedsLogin(_)),
            dead,
            "{error}"
        );
    }
}

#[tokio::test]
async fn unread_filter_starts_with_the_sort_field_and_search_quotes_are_escaped() {
    let fake = mailbox(|_, _| {
        (
            200,
            json!({
                "value": [{
                    "id": "m1", "subject": "Hi", "isRead": false, "isDraft": false,
                    "hasAttachments": false, "bodyPreview": "…",
                    "from": { "emailAddress": { "name": "Bob", "address": "bob@example.com" } },
                    "toRecipients": [{ "emailAddress": { "address": "me@example.com" } }],
                }],
                "@odata.nextLink": "https://next",
            }),
        )
    })
    .await;
    let server = fake.signed_in().await;

    let listed = server
        .run(
            "list_messages",
            json!({ "unread_only": true, "limit": 500 }),
        )
        .await
        .unwrap();
    server
        .run(
            "search_messages",
            json!({ "query": r#"subject:"Q4 plan""# }),
        )
        .await
        .unwrap();

    assert_eq!(listed["more"], true);
    assert_eq!(listed["messages"][0]["from"], "Bob <bob@example.com>");
    assert_eq!(listed["messages"][0]["unread"], true);
    let list = &fake.requests("GET", "/graph/me/mailFolders/inbox/messages")[0];
    assert_eq!(list.query("$top"), Some("50"));
    assert!(
        list.query("$filter")
            .unwrap()
            .starts_with("receivedDateTime ")
    );
    assert!(list.prefer.contains("ImmutableId"));
    let search = &fake.requests("GET", "/graph/me/messages")[0];
    assert_eq!(search.query("$search"), Some(r#""subject:\"Q4 plan\"""#));
    assert_eq!(search.query("$orderby"), None, "搜索不能带排序");
}

#[tokio::test]
async fn reading_a_message_asks_for_text_and_lists_attachments() {
    let fake = mailbox(|request, _| {
        if request.path.ends_with("/attachments") {
            return (
                200,
                json!({ "value": [{ "name": "a.pdf", "contentType": "application/pdf", "size": 9 }] }),
            );
        }
        (
            200,
            json!({ "id": "a/b", "hasAttachments": true, "body": { "contentType": "text", "content": "正文" } }),
        )
    })
    .await;
    let server = fake.signed_in().await;

    let message = server
        .run("get_message", json!({ "message_id": "a/b" }))
        .await
        .unwrap();

    assert_eq!(message["body"], "正文");
    assert_eq!(message["attachments"][0]["name"], "a.pdf");
    let read = &fake.requests("GET", "/graph/me/messages/a%2Fb")[0];
    assert!(read.prefer.contains(r#"outlook.body-content-type="text""#));
}

#[tokio::test]
async fn a_reply_draft_keeps_the_quote_and_escapes_the_new_text() {
    let fake = mailbox(|request, _| {
        if request.is("POST", "/graph/me/messages/m1/createReplyAll") {
            return (
                201,
                json!({ "id": "d1", "body": { "contentType": "html", "content": "<html><BODY dir=\"ltr\"><p>原文</p></BODY></html>" } }),
            );
        }
        (200, draft(true))
    })
    .await;
    let server = fake.signed_in().await;

    let view = server
        .run(
            "create_reply_draft",
            json!({ "message_id": "m1", "body": "1 < 2\n好", "reply_all": true }),
        )
        .await
        .unwrap();

    assert_eq!(view["draft_id"], "d1");
    assert_eq!(view["to"][0], "Ann <ann@example.com>");
    let patch = &fake.requests("PATCH", "/graph/me/messages/d1")[0];
    assert_eq!(
        patch.json["body"]["content"],
        "<html><BODY dir=\"ltr\"><div>1 &lt; 2<br>好</div><br><p>原文</p></BODY></html>"
    );
}

#[tokio::test]
async fn updating_a_draft_touches_only_the_given_fields() {
    let fake = mailbox(|_, _| (200, draft(true))).await;
    let server = fake.signed_in().await;

    server
        .run(
            "update_draft",
            json!({ "draft_id": "d1", "subject": "新主题" }),
        )
        .await
        .unwrap();

    let patch = &fake.requests("PATCH", "/graph/me/messages/d1")[0];
    assert_eq!(patch.json, json!({ "subject": "新主题" }));
}

#[tokio::test]
async fn an_empty_id_never_reaches_graph() {
    let fake = mailbox(|_, _| (200, Value::Null)).await;
    let server = fake.signed_in().await;
    for (tool, args) in [
        ("get_message", json!({ "message_id": "" })),
        ("update_draft", json!({ "draft_id": " " })),
    ] {
        assert!(server.run(tool, args).await.is_err());
    }
    assert!(
        fake.seen
            .lock()
            .unwrap()
            .iter()
            .all(|s| !s.path.starts_with("/graph"))
    );
}

/// 经真的 MCP 往返：被拒是工具错误（确定没发），5xx 是协议错误（komo 记成结果不明）。
#[tokio::test]
async fn over_mcp_a_refused_write_and_an_unclear_write_are_told_apart() {
    for (status, unclear) in [(403, false), (503, true)] {
        let fake = mailbox(move |request, _| {
            if request.method == Method::PATCH {
                return (
                    status,
                    json!({ "error": { "code": "Nope", "message": "no" } }),
                );
            }
            (200, draft(true))
        })
        .await;
        let server = fake.signed_in().await;
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(async move {
            server
                .serve(server_io)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let client = ().serve(client_io).await.unwrap();

        let args = json!({ "draft_id": "d1", "subject": "x" })
            .as_object()
            .cloned()
            .unwrap();
        let result = client
            .call_tool(CallToolRequestParams::new("update_draft").with_arguments(args))
            .await;

        match result {
            Ok(result) => {
                assert!(!unclear);
                assert_eq!(result.is_error, Some(true));
            }
            Err(ServiceError::McpError(error)) => {
                assert!(unclear);
                assert!(error.message.contains("结果不明"), "{error:?}");
            }
            Err(other) => panic!("{other:?}"),
        }
        client.cancel().await.unwrap();
        serving.await.unwrap();
    }
}

#[test]
fn there_is_no_send_tool() {
    assert!(tools().iter().all(|tool| !tool.name.starts_with("send")));
}

const QUOTED: &str = "<html><head><style>p{}</style></head><body dir=\"ltr\"><div>old &amp; 旧<br>line</div><br><hr tabindex=\"-1\"><div id=\"divRplyFwdMsg\" dir=\"ltr\"><b>From:</b> Ann</div></body></html>";
const REPLACED: &str = "<html><head><style>p{}</style></head><body dir=\"ltr\"><div>新的<br>两行</div><br><hr tabindex=\"-1\"><div id=\"divRplyFwdMsg\" dir=\"ltr\"><b>From:</b> Ann</div></body></html>";

fn people(addresses: &[&str]) -> Value {
    addresses
        .iter()
        .map(|address| json!({ "emailAddress": { "address": address, "name": address } }))
        .collect()
}

/// 假的草稿：PATCH 改得动它，GET 读到改后的样子。`text` 是纯文本正文。
async fn drafts(html: &'static str, send_status: u16) -> Microsoft {
    let state = Arc::new(Mutex::new(json!({
        "id": "d1", "subject": "报价", "isDraft": true, "hasAttachments": false,
        "from": { "emailAddress": { "name": "Me", "address": "me@x.com" } },
        "toRecipients": people(&["ann@x.com"]),
        "ccRecipients": people(&["bo@x.com"]),
        "bccRecipients": people(&["hidden@x.com"]),
    })));
    mailbox(move |request, _| {
        let mut draft = state.lock().unwrap();
        if request.path.ends_with("/send") {
            if send_status == 202 {
                draft["isDraft"] = json!(false);
            }
            return (send_status, Value::Null);
        }
        if request.method == Method::PATCH {
            for (key, value) in request.json.as_object().unwrap() {
                draft[key] = value.clone();
            }
            return (200, draft.clone());
        }
        let mut view = draft.clone();
        view["body"] = if request.prefer.contains(r#"content-type="html""#) {
            json!({ "contentType": "html", "content": html })
        } else {
            json!({ "contentType": "text", "content": "正文\r\n" })
        };
        (200, view)
    })
    .await
}

async fn outlook(fake: &Microsoft) -> super::mailbox::Outlook {
    super::mailbox::Outlook {
        graph: fake.signed_in().await.graph,
    }
}

fn edit(to: &[&str], cc: &[&str], subject: &str, body: Option<&str>) -> crate::mail::Edit {
    let list = |list: &[&str]| {
        list.iter()
            .map(|a| crate::mail::Address::parse(a).unwrap())
            .collect()
    };
    crate::mail::Edit {
        to: list(to),
        cc: list(cc),
        subject: subject.into(),
        body: body.map(str::to_string),
    }
}

const D1: &str = "/graph/me/messages/d1";
const SEND: &str = "/graph/me/messages/d1/send";

#[tokio::test]
async fn a_draft_reads_without_its_quote_and_sends_untouched() {
    let fake = drafts(QUOTED, 202).await;
    let mail = outlook(&fake).await;

    let draft = mail.read("d1").await.unwrap();
    assert_eq!(draft.from.as_deref(), Some("Me <me@x.com>"));
    assert_eq!(draft.to, ["ann@x.com"]);
    assert_eq!(draft.bcc, ["hidden@x.com"]);
    assert_eq!(draft.body, "old & 旧\nline");
    assert!(draft.quoted && draft.body_locked.is_none());

    let same = edit(
        &["Ann <ANN@x.com>"],
        &["bo@x.com"],
        "报价",
        Some(&draft.body),
    );
    mail.send("d1", &same).await.unwrap();
    assert!(fake.requests("PATCH", D1).is_empty());
    let sends = fake.requests("POST", SEND);
    assert_eq!(sends.len(), 1);
    assert!(sends[0].has_length);

    let again = mail.send("d1", &same).await.unwrap_err();
    assert!(matches!(again, MailError::Failed(_)), "{again}");
    assert_eq!(fake.requests("POST", SEND).len(), 1);
}

#[tokio::test]
async fn edits_are_patched_and_the_quote_survives() {
    let fake = drafts(QUOTED, 202).await;
    let mail = outlook(&fake).await;

    mail.send(
        "d1",
        &edit(&["Cy <cy@x.com>"], &[], "新主题", Some("新的\n两行")),
    )
    .await
    .unwrap();

    let patch = &fake.requests("PATCH", D1)[0].json;
    assert_eq!(
        patch["toRecipients"],
        json!([{ "emailAddress": { "address": "cy@x.com", "name": "Cy" } }])
    );
    assert_eq!(patch["ccRecipients"], json!([]));
    assert_eq!(patch["subject"], "新主题");
    assert_eq!(patch["body"]["contentType"], "html");
    assert_eq!(patch["body"]["content"], REPLACED);
    assert!(patch.get("bccRecipients").is_none());
    assert_eq!(fake.requests("POST", SEND).len(), 1);
}

#[tokio::test]
async fn a_body_without_a_quote_is_read_and_written_as_text() {
    let fake = drafts(
        "<html><body><div class=\"PlainText\">正文</div></body></html>",
        202,
    )
    .await;
    let mail = outlook(&fake).await;

    let draft = mail.read("d1").await.unwrap();
    assert_eq!(draft.body, "正文\r\n");
    assert!(!draft.quoted && draft.body_locked.is_none());

    mail.send(
        "d1",
        &edit(&["ann@x.com"], &["bo@x.com"], "报价", Some("改过")),
    )
    .await
    .unwrap();
    assert_eq!(
        fake.requests("PATCH", D1)[0].json,
        json!({ "body": { "contentType": "text", "content": "改过" } })
    );
}

#[tokio::test]
async fn a_rich_body_cannot_be_edited() {
    let fake = drafts(
        "<html><body><table><tr><td>1</td></tr></table></body></html>",
        202,
    )
    .await;
    let mail = outlook(&fake).await;
    assert!(mail.read("d1").await.unwrap().body_locked.is_some());
    let error = mail
        .send("d1", &edit(&["ann@x.com"], &[], "报价", Some("x")))
        .await
        .unwrap_err();
    assert!(matches!(error, MailError::Failed(_)), "{error}");
    assert!(fake.requests("PATCH", D1).is_empty() && fake.requests("POST", SEND).is_empty());
}

#[tokio::test]
async fn only_an_unanswered_send_is_uncertain() {
    let fake = drafts(QUOTED, 503).await;
    let mail = outlook(&fake).await;
    let error = mail
        .send("d1", &edit(&["ann@x.com"], &["bo@x.com"], "报价", None))
        .await
        .unwrap_err();
    assert!(matches!(error, MailError::Uncertain(_)), "{error}");

    let fake = mailbox(|request, _| {
        if request.method == Method::PATCH {
            return (503, Value::Null);
        }
        (200, draft(true))
    })
    .await;
    let mail = outlook(&fake).await;
    let error = mail
        .send("d1", &edit(&["ann@example.com"], &[], "别的", None))
        .await
        .unwrap_err();
    assert!(matches!(error, MailError::Failed(_)), "{error}");
}

#[tokio::test]
async fn recipients_that_did_not_take_stop_the_send() {
    let fake = mailbox(|_, _| (200, draft(true))).await;
    let mail = outlook(&fake).await;
    let error = mail
        .send("d1", &edit(&["other@x.com"], &[], "报价", None))
        .await
        .unwrap_err();
    assert!(matches!(error, MailError::Failed(_)), "{error}");
    assert!(fake.requests("POST", SEND).is_empty());
}

#[tokio::test]
async fn a_missing_draft_is_named_and_a_401_is_retried_once() {
    let fake = mailbox(|_, _| (404, json!({ "error": { "code": "ErrorItemNotFound" } }))).await;
    let error = outlook(&fake).await.read("d1").await.unwrap_err();
    assert!(error.to_string().contains("草稿不在了"), "{error}");

    let fake = mailbox(|_, _| (401, Value::Null)).await;
    let error = outlook(&fake).await.read("d1").await.unwrap_err();
    assert!(matches!(error, MailError::Failed(_)), "{error}");
    assert_eq!(fake.requests("GET", D1).len(), 2, "401 换一次 token 再试");
}

#[tokio::test]
async fn updating_a_reply_drafts_body_keeps_the_quote() {
    let fake = drafts(QUOTED, 202).await;
    let server = fake.signed_in().await;
    server
        .run(
            "update_draft",
            json!({ "draft_id": "d1", "body": "新的\n两行" }),
        )
        .await
        .unwrap();
    assert_eq!(
        fake.requests("PATCH", D1)[0].json["body"]["content"],
        REPLACED
    );
}

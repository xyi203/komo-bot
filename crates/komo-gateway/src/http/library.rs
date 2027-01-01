//! `/v1/library`：资料库（`docs/library.md`）。业务在 [`komo_app::library`]。
//!
//! 文件是 bot 写的，可能是带脚本的网页，和 Komo 同一个地址。所以除 PDF 外一律带 `Content-Security-Policy: sandbox`：
//! 浏览器把它当成另一个来源，它的脚本拿不到登录状态，也调不了 `/v1`。直接在新标签页打开也一样。

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::Response;
use komo_kernel::protocol::library::{
    LibraryItem, LibraryQuery, LibraryResponse, LibraryUpdateRequest,
};
use serde::Deserialize;

use super::Api;
use super::error::{ApiFailure, ApiResult};

/// 不给 `allow-same-origin`，给了隔离就没了。
const ISOLATED: &str =
    "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; frame-ancestors 'self'";
/// 浏览器自带的 PDF 阅读器在 `sandbox` 里打不开；PDF 里的脚本本来就碰不到网页。
const PDF: &str = "frame-ancestors 'self'";

/// `GET /v1/library?bot=`
pub async fn list(
    State(api): State<Api>,
    Query(query): Query<LibraryQuery>,
) -> ApiResult<Json<LibraryResponse>> {
    let library = api.state.app.library();
    Ok(Json(library.list(query.bot.as_deref()).await?))
}

/// `PUT /v1/library/{id}`
pub async fn update(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<LibraryUpdateRequest>,
) -> ApiResult<Json<LibraryItem>> {
    Ok(Json(
        api.state.app.library().star(&id, request.starred).await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    download: bool,
}

/// `GET /v1/library/{id}/file`：最新一版；`?download=true` 存成文件。
pub async fn file(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<FileQuery>,
) -> ApiResult<Response> {
    let (name, path) = api.state.app.library().file(&id).await?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiFailure::not_found(format!("资料 {id} 的文件")))?;
    let kind = komo_app::library::content_type(&name);
    let inline = !query.download && kind != "application/octet-stream";
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, kind)
        .header(header::CONTENT_DISPOSITION, disposition(inline, &name))
        .header(
            header::CONTENT_SECURITY_POLICY,
            if kind == "application/pdf" {
                PDF
            } else {
                ISOLATED
            },
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "private, no-cache")
        .body(Body::from(bytes))
        .expect("文件响应"))
}

/// 文件名按 RFC 5987 编码，中文名和引号都不会弄坏响应头。
fn disposition(inline: bool, name: &str) -> String {
    let kind = if inline { "inline" } else { "attachment" };
    let encoded: String = name
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect();
    format!("{kind}; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::TestGateway;
    use komo_app::library::Source;
    use komo_kernel::types::ids::SessionId;

    async fn get(gw: &TestGateway, path: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(format!("{}{path}", gw.base_url()))
            .bearer_auth(gw.token())
            .send()
            .await
            .expect("请求发得出去")
    }

    async fn deliver(gw: &TestGateway, name: &str, body: &str) -> LibraryItem {
        let dir = std::fs::canonicalize(&gw.state().home).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let bot = gw.state().snapshot().agent.default_bot.clone();
        let (main, _) = gw.state().app.durable.main_session(&bot).await.unwrap();
        let session = SessionId::from_raw(main.id);
        let library = gw.state().app.library();
        let delivered = library.deliver(&session, Source::File(path), None, None);
        delivered.await.unwrap().0
    }

    #[tokio::test]
    async fn a_delivered_page_is_served_in_its_own_origin() {
        let gw = TestGateway::start().await;
        let page = deliver(&gw, "页面.html", "<script>1</script>").await;
        let response = get(&gw, &format!("/v1/library/{}/file", page.id)).await;
        assert_eq!(response.status().as_u16(), 200);
        let header = |name: &str| response.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(header("content-type"), "text/html; charset=utf-8");
        let policy = header("content-security-policy");
        assert!(policy.starts_with("sandbox "), "{policy}");
        assert!(!policy.contains("allow-same-origin"), "{policy}");
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert_eq!(
            header("content-disposition"),
            "inline; filename*=UTF-8''%E9%A1%B5%E9%9D%A2.html"
        );
        assert_eq!(response.text().await.unwrap(), "<script>1</script>");

        let saved = get(&gw, &format!("/v1/library/{}/file?download=true", page.id)).await;
        let saved = saved.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(saved.starts_with("attachment;"), "{saved}");
    }

    #[tokio::test]
    async fn items_are_listed_starred_and_need_a_login() {
        let gw = TestGateway::start().await;
        let item = deliver(&gw, "a.bin", "x").await;
        let list = get(&gw, &format!("/v1/library?bot={}", item.bot)).await;
        let list: LibraryResponse = list.json().await.unwrap();
        assert_eq!(list.items, vec![item.clone()]);
        let none: LibraryResponse = get(&gw, "/v1/library?bot=nope").await.json().await.unwrap();
        assert!(none.items.is_empty());

        let starred = reqwest::Client::new()
            .put(format!("{}/v1/library/{}", gw.base_url(), item.id))
            .bearer_auth(gw.token())
            .json(&LibraryUpdateRequest { starred: true })
            .send()
            .await
            .unwrap();
        assert!(starred.json::<LibraryItem>().await.unwrap().starred);
        assert_eq!(
            get(&gw, "/v1/library/nope/file").await.status().as_u16(),
            404
        );

        let url = format!("{}/v1/library/{}/file", gw.base_url(), item.id);
        assert_eq!(reqwest::get(url).await.unwrap().status().as_u16(), 401);
    }
}

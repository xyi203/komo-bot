//! 网页壳的网关侧（`docs/clients.md` D5）：Host 校验与静态文件。登录与会话在 [`crate::auth`]。
//!
//! - **Host 校验**：只接受回环、监听地址、`[gateway] trusted_hosts` 与 `[auth.oidc] public_url` 的
//!   主机，挡 DNS 重绑定。它只负责放行，不替代鉴权（`auth` 层仍然要登录 cookie 或令牌）。
//!
//! 静态文件不嵌进二进制：从 `[web] dir`（或二进制旁的 `web/`）按请求读，目录不存在就是没有网页。

use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use komo_kernel::protocol::http::ErrorCode;

use crate::http::Api;
use crate::http::error::ApiFailure;

/// 哪些 `Host` 放行。
#[derive(Debug, Clone)]
pub struct HostPolicy {
    /// 小写、不带端口与方括号的主机名。
    allowed: Vec<String>,
}

impl HostPolicy {
    /// 回环地址 + 监听地址 + 配置里列的主机名。
    pub fn new(listen: SocketAddr, trusted: &[String]) -> Self {
        let mut allowed: Vec<String> = ["127.0.0.1", "localhost", "::1"]
            .iter()
            .map(|host| host.to_string())
            .collect();
        allowed.push(listen.ip().to_string());
        allowed.extend(trusted.iter().map(|host| hostname(host)));
        allowed.sort();
        allowed.dedup();
        HostPolicy { allowed }
    }

    /// `Host` 头的值是否放行。端口不参与比较：同一台机器上端口不是身份。
    pub fn allows(&self, host: &str) -> bool {
        let host = hostname(host);
        !host.is_empty() && self.allowed.contains(&host)
    }
}

/// `Host` / 配置值 → 小写主机名（去端口、去 IPv6 方括号、去结尾的点）。
fn hostname(raw: &str) -> String {
    let raw = raw.trim();
    let name = if let Some(rest) = raw.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        match raw.rsplit_once(':') {
            // 恰好一个冒号才是 `主机:端口`；裸 IPv6（多个冒号）原样留着。
            Some((host, port))
                if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) =>
            {
                host
            }
            _ => raw,
        }
    };
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// Host 策略与静态目录。
#[derive(Debug)]
pub struct WebAuth {
    hosts: HostPolicy,
    web_dir: Option<PathBuf>,
    pub(crate) renderer: crate::render::Renderer,
    /// 静态文件的 gzip 结果：键是文件路径，按（修改时间、长度）判断还新不新。
    gzipped: std::sync::Mutex<std::collections::HashMap<PathBuf, Gzipped>>,
}

#[derive(Debug, Clone)]
struct Gzipped {
    modified: Option<std::time::SystemTime>,
    len: u64,
    body: axum::body::Bytes,
}

impl WebAuth {
    pub fn new(listen: SocketAddr, trusted_hosts: &[String], web_dir: Option<PathBuf>) -> Self {
        WebAuth {
            hosts: HostPolicy::new(listen, trusted_hosts),
            renderer: crate::render::Renderer::new(web_dir.clone()),
            web_dir,
            gzipped: Default::default(),
        }
    }

    pub fn web_dir(&self) -> Option<&Path> {
        self.web_dir.as_deref()
    }
}

// ---------------------------------------------------------------- 请求头

/// `Cookie` 头里名叫 `name` 的那个值。
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then(|| value.trim().to_string())
        })
}

/// `Origin` 是不是自己人：与 `Host` 同源，或等于某个公开地址（`[auth.oidc] public_url` /
/// `extra_public_urls`）的源。
/// 没带 `Origin` 不算：会改东西的请求，浏览器一定会带。
///
/// 经隧道 / 反向代理时 `Host` 可能被改写成内网地址，所以公开地址也认——它是操作者自己配的。
pub fn same_origin(headers: &HeaderMap, public_origins: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if public_origins
        .iter()
        .any(|public| origin.eq_ignore_ascii_case(public))
    {
        return true;
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    authority.is_some_and(|authority| authority.eq_ignore_ascii_case(host.trim()))
}

// ---------------------------------------------------------------- 中间件与接口

/// 最外层：`Host` 不在名单里一律 403（包括静态文件、`/healthz`、`/auth/*`）。
pub async fn host_guard(
    State(web): State<Arc<WebAuth>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiFailure> {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| request.uri().authority().map(|a| a.to_string()));
    if host.as_deref().is_some_and(|host| web.hosts.allows(host)) {
        return Ok(next.run(request).await);
    }
    Err(ApiFailure::new(
        ErrorCode::Denied,
        "Host 不在允许的名单里（回环地址、监听地址，或 config.toml 的 [gateway] trusted_hosts）",
    ))
}

// ---------------------------------------------------------------- 静态文件

/// 路由表没有命中的请求：`/v1/*` 回 JSON 404；其余先找静态文件，没有扩展名的路径回落到壳 html
/// （客户端路由），带扩展名而找不到的（缺的脚本、图片）老实 404。
pub async fn fallback(State(api): State<Api>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    if path == "/v1" || path.starts_with("/v1/") {
        return ApiFailure::not_found(&path).into_response();
    }
    let Some(dir) = api.web.web_dir() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if *request.method() == Method::GET
        && let Some(page) = crate::http::first_screen::page(&api, &path, request.headers()).await
    {
        return page;
    }
    match resolve(dir, &path).await {
        Some(file) => {
            let gzip = accepts_gzip(request.headers());
            serve_file(
                &api.web,
                &file,
                &path,
                request.method() == Method::HEAD,
                gzip,
            )
            .await
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// URL 路径 → 目录里的文件。`..`、绝对路径、以 `.` 开头的段一律不认。
async fn resolve(dir: &Path, url_path: &str) -> Option<PathBuf> {
    let relative = Path::new(url_path.trim_start_matches('/'));
    let mut file = dir.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let part = part.to_str()?;
                if part.starts_with('.') || part.contains('\\') {
                    return None;
                }
                file.push(part);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if tokio::fs::metadata(&file)
        .await
        .is_ok_and(|meta| meta.is_file())
    {
        return Some(file);
    }
    let has_extension = relative.extension().is_some();
    if has_extension {
        return None;
    }
    // 壳 html：TanStack Start 的 SPA 模式叫 `_shell.html`，普通静态站是 `index.html`。
    for name in ["_shell.html", "index.html"] {
        let shell = dir.join(name);
        if tokio::fs::metadata(&shell)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            return Some(shell);
        }
    }
    None
}

/// 请求接受 gzip 吗（`Accept-Encoding` 里有 `gzip` 且 q 不是 0）。
pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|item| {
            let mut parts = item.split(';');
            let name = parts.next().unwrap_or("").trim();
            if !name.eq_ignore_ascii_case("gzip") {
                return false;
            }
            !parts.any(|param| {
                param
                    .trim()
                    .strip_prefix("q=")
                    .and_then(|q| q.trim().parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            })
        })
}

/// 值得压缩的文本类型（图片、字体、wasm 之类本身已压缩或收益小）。
fn compressible(file: &Path) -> bool {
    matches!(
        file.extension().and_then(|ext| ext.to_str()).unwrap_or(""),
        "html" | "js" | "mjs" | "css" | "json" | "map" | "webmanifest" | "svg" | "txt"
    )
}

/// 小于这个的文件不压：省下的字节抵不过一次往返里的头与 CPU。
const GZIP_MIN: usize = 1024;

/// 文件的 gzip 结果：缓存里还新就直接给，否则压一次放回去。压不了就是 `None`（照原样发）。
async fn gzipped(web: &WebAuth, file: &Path, body: &[u8]) -> Option<axum::body::Bytes> {
    let meta = tokio::fs::metadata(file).await.ok()?;
    let (modified, len) = (meta.modified().ok(), meta.len());
    // 读文件与取元数据之间文件可能被换（安装新网页）：长度对不上就不压也不缓存。
    if len != body.len() as u64 {
        return None;
    }
    {
        let cache = web
            .gzipped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hit) = cache.get(file)
            && hit.modified == modified
            && hit.len == len
        {
            return Some(hit.body.clone());
        }
    }
    let compressed = axum::body::Bytes::from(gzip_bytes(body.to_vec()).await?);
    web.gzipped
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            file.to_path_buf(),
            Gzipped {
                modified,
                len,
                body: compressed.clone(),
            },
        );
    Some(compressed)
}

async fn serve_file(
    web: &WebAuth,
    file: &Path,
    url_path: &str,
    head: bool,
    gzip: bool,
) -> Response {
    let Ok(body) = tokio::fs::read(file).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let compressible = compressible(file) && body.len() >= GZIP_MIN;
    let encoded = if compressible && gzip {
        gzipped(web, file, &body).await
    } else {
        None
    };
    let is_html = file.extension().is_some_and(|ext| ext == "html");
    // 带哈希的构建产物永不变；壳与其余文件每次问一下。
    let cache = if url_path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type(file))
        .header(header::CACHE_CONTROL, cache)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if is_html {
        builder = builder
            .header(header::REFERRER_POLICY, "no-referrer")
            .header(header::X_FRAME_OPTIONS, "DENY");
    }
    if compressible {
        // 同一个 URL 按 Accept-Encoding 给不同的字节：缓存要按它分开存。
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    let body = match encoded {
        Some(encoded) => {
            builder = builder.header(header::CONTENT_ENCODING, "gzip");
            encoded
        }
        None => axum::body::Bytes::from(body),
    };
    let length = body.len();
    let body = if head {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from(body)
    };
    builder
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// 画好的一页，头和壳的一样；每次都不同，不进缓存。
pub(crate) async fn html_page(html: String, gzip: bool) -> Response {
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_FRAME_OPTIONS, "DENY")
        .header(header::VARY, "Accept-Encoding");
    let compressed = if gzip {
        gzip_bytes(html.clone().into_bytes()).await
    } else {
        None
    };
    match compressed {
        Some(body) => builder
            .header(header::CONTENT_ENCODING, "gzip")
            .body(body.into()),
        None => builder.body(html.into()),
    }
    .expect("HTML 响应")
}

async fn gzip_bytes(raw: Vec<u8>) -> Option<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(
            Vec::with_capacity(raw.len() / 3),
            flate2::Compression::default(),
        );
        encoder.write_all(&raw).ok()?;
        encoder.finish().ok()
    })
    .await
    .ok()?
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|ext| ext.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// 没有配 `[web] dir` 时的默认：二进制旁的 `web/`，存在才算。
pub fn default_web_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("web");
    dir.is_dir().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn policy(listen: &str, trusted: &[&str]) -> HostPolicy {
        let trusted: Vec<String> = trusted.iter().map(|host| host.to_string()).collect();
        HostPolicy::new(listen.parse().expect("地址"), &trusted)
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).expect("头名"),
                HeaderValue::from_str(value).expect("头值"),
            );
        }
        map
    }

    #[test]
    fn loopback_hosts_are_allowed_with_any_port() {
        let policy = policy("127.0.0.1:7777", &[]);
        for host in [
            "127.0.0.1:7777",
            "localhost",
            "LOCALHOST:5173",
            "[::1]:7777",
            "::1",
        ] {
            assert!(policy.allows(host), "{host}");
        }
    }

    #[test]
    fn a_foreign_host_is_refused_unless_trusted() {
        let closed = policy("127.0.0.1:7777", &[]);
        assert!(!closed.allows("evil.example.com"));
        assert!(!closed.allows("evil.example.com:7777"));
        assert!(!closed.allows(""));
        let open = policy("127.0.0.1:7777", &["Komo.Example.com"]);
        assert!(open.allows("komo.example.com"));
        assert!(open.allows("komo.example.com:443"));
        assert!(!open.allows("evil.example.com"));
    }

    #[test]
    fn the_listen_address_itself_is_allowed() {
        let policy = policy("192.168.1.5:7777", &[]);
        assert!(policy.allows("192.168.1.5:7777"));
        assert!(!policy.allows("192.168.1.6:7777"));
    }

    #[test]
    fn the_session_cookie_is_found_among_others() {
        let map = headers(&[("cookie", "a=1; komo_session=tok; b=2")]);
        assert_eq!(cookie_value(&map, "komo_session").as_deref(), Some("tok"));
        assert_eq!(
            cookie_value(&headers(&[("cookie", "a=1")]), "komo_session"),
            None
        );
    }

    #[test]
    fn origin_must_match_host() {
        let ok = headers(&[
            ("host", "127.0.0.1:7777"),
            ("origin", "http://127.0.0.1:7777"),
        ]);
        assert!(same_origin(&ok, &[]));
        let other = headers(&[
            ("host", "127.0.0.1:7777"),
            ("origin", "http://evil.example.com"),
        ]);
        assert!(!same_origin(&other, &[]));
        // 公开地址的源也算自己人（经隧道时 Host 可能被改写）。
        let behind_tunnel = headers(&[
            ("host", "127.0.0.1:7777"),
            ("origin", "https://komo.example.com"),
        ]);
        let publics = [
            "https://komo.example.com".to_string(),
            "https://komo.tail1.ts.net:8443".to_string(),
        ];
        assert!(same_origin(&behind_tunnel, &publics));
        assert!(!same_origin(&behind_tunnel, &[]));
        // 额外的公开地址同样认。
        let via_tailnet = headers(&[
            ("host", "127.0.0.1:7777"),
            ("origin", "https://komo.tail1.ts.net:8443"),
        ]);
        assert!(same_origin(&via_tailnet, &publics));
        let missing = headers(&[("host", "127.0.0.1:7777")]);
        assert!(!same_origin(&missing, &[]));
    }

    #[tokio::test]
    async fn static_paths_cannot_leave_the_directory() {
        let dir = tempfile::tempdir().expect("目录");
        std::fs::write(dir.path().join("_shell.html"), "<html>").unwrap();
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("assets/app.js"), "x").unwrap();
        assert!(resolve(dir.path(), "/assets/app.js").await.is_some());
        assert!(resolve(dir.path(), "/../secret").await.is_none());
        assert!(
            resolve(dir.path(), "/assets/../../secret.txt")
                .await
                .is_none()
        );
        assert!(resolve(dir.path(), "/.env").await.is_none());
        // 客户端路由回落到壳；缺的资源不回落。
        assert!(
            resolve(dir.path(), "/sessions/abc")
                .await
                .unwrap()
                .ends_with("_shell.html")
        );
        assert!(resolve(dir.path(), "/assets/missing.js").await.is_none());
    }

    #[test]
    fn gzip_is_accepted_unless_refused() {
        let accept = |value: &str| accepts_gzip(&headers(&[("accept-encoding", value)]));
        assert!(accept("gzip, deflate, br"));
        assert!(accept("br;q=1.0, GZIP;q=0.5"));
        assert!(!accept("gzip;q=0"));
        assert!(!accept("br, deflate"));
        assert!(!accept("identity"));
        assert!(!accepts_gzip(&HeaderMap::new()));
    }

    /// 接受 gzip 的拿到压缩过的字节（解开等于原文件），不接受的拿原样；小文件与图片不压；
    /// 文件换了之后不再给旧的压缩结果。
    #[tokio::test]
    async fn text_assets_are_gzipped_when_accepted() {
        use std::io::Read;
        let dir = tempfile::tempdir().expect("目录");
        let web = WebAuth::new("127.0.0.1:0".parse().unwrap(), &[], Some(dir.path().into()));
        let big = "console.log('komo');\n".repeat(400);
        let js = dir.path().join("app.js");
        std::fs::write(&js, &big).unwrap();
        let body = |response: Response| async move {
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec()
        };
        let gunzip = |bytes: &[u8]| {
            let mut out = String::new();
            flate2::read::GzDecoder::new(bytes)
                .read_to_string(&mut out)
                .unwrap();
            out
        };

        let response = serve_file(&web, &js, "/assets/app.js", false, true).await;
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
        let length: usize = response.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = body(response).await;
        assert_eq!(bytes.len(), length);
        assert!(
            bytes.len() < big.len() / 4,
            "{} vs {}",
            bytes.len(),
            big.len()
        );
        assert_eq!(gunzip(&bytes), big);

        let response = serve_file(&web, &js, "/assets/app.js", false, false).await;
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(body(response).await, big.as_bytes());

        // HEAD：头与 GET 一致，没有正文。
        let response = serve_file(&web, &js, "/assets/app.js", true, true).await;
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        assert!(body(response).await.is_empty());

        // 换了内容（长度也变）：给新内容的压缩结果。
        let newer = "console.log('new');\n".repeat(500);
        std::fs::write(&js, &newer).unwrap();
        let response = serve_file(&web, &js, "/assets/app.js", false, true).await;
        assert_eq!(gunzip(&body(response).await), newer);

        let small = dir.path().join("small.js");
        std::fs::write(&small, "x").unwrap();
        let response = serve_file(&web, &small, "/assets/small.js", false, true).await;
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        let png = dir.path().join("big.png");
        std::fs::write(&png, vec![0u8; 4096]).unwrap();
        let response = serve_file(&web, &png, "/big.png", false, true).await;
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(response.headers().get(header::VARY).is_none());
    }
}

//! MCP 登录用的 HTTP 客户端（`docs/mcp.md` §2.1）：照 rmcp 默认那个，防止授权服务器的域名解析到内网，
//! 只多放行一段——fake-ip DNS 的 `198.18.0.0/15`。
//!
//! 本机代理开了 fake-ip 时，公网域名都解析成这一段里的假地址，真正的连接由代理转出去；rmcp 把它当保留
//! 地址拒掉，且没有开关。这一段是 RFC 2544 的测试网段，不会有内网服务。只放行**域名解析出来的**，URL
//! 里直接写这种地址的照样拒；内网、回环、链路本地仍按 rmcp 的规则。

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use rmcp::transport::auth::{AuthError, AuthorizationManager};
use rmcp::transport::{
    OAuthAddressPolicy, OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture,
    OAuthHttpRedirectPolicy, OAuthHttpRequest,
};

// 三个上限与 rmcp 默认客户端相同。
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

const PROXY_ENV_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// 代替 [`AuthorizationManager::new`]：登录与刷新的请求都走本模块的客户端。
pub(crate) async fn manager(url: &str) -> Result<AuthorizationManager, AuthError> {
    let base = Url::parse(url).map_err(|error| AuthError::InternalError(error.to_string()))?;
    let client = Client::new(&base).map_err(|error| AuthError::InternalError(error.to_string()))?;
    AuthorizationManager::new_with_oauth_http_client(base, Arc::new(client)).await
}

/// fake-ip DNS 默认用的那一段。
fn is_fake_ip(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 198 && v4.octets()[1] & 0xfe == 18)
}

fn allows_resolved_ip(policy: &OAuthAddressPolicy, ip: IpAddr) -> bool {
    is_fake_ip(ip) || policy.allows_resolved_ip(ip)
}

fn normalize_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// 走代理的请求只解析代理自己的名字，目标由代理解析：代理的主机不过滤。
fn proxy_hosts(proxies: impl IntoIterator<Item = String>) -> Arc<[String]> {
    proxies
        .into_iter()
        .filter_map(|proxy| {
            let proxy = if proxy.contains("://") {
                proxy
            } else {
                format!("http://{proxy}")
            };
            Url::parse(&proxy).ok()?.host_str().map(normalize_host)
        })
        .collect()
}

/// 系统解析，再按 [`allows_resolved_ip`] 筛。
#[derive(Clone)]
struct Resolver {
    policy: OAuthAddressPolicy,
    proxy_hosts: Arc<[String]>,
}

impl Resolver {
    fn select(
        &self,
        host: &str,
        resolved: Vec<SocketAddr>,
    ) -> Result<Vec<SocketAddr>, OAuthHttpClientError> {
        let host = normalize_host(host);
        if self.proxy_hosts.contains(&host) {
            return Ok(resolved);
        }
        let allowed: Vec<SocketAddr> = resolved
            .into_iter()
            .filter(|addr| allows_resolved_ip(&self.policy, addr.ip()))
            .collect();
        if allowed.is_empty() {
            tracing::warn!(host, "MCP 登录：域名只解析到内网或保留地址，拒绝连接");
            return Err(format!("`{host}` 只解析到内网或保留地址，登录请求不连这种地址").into());
        }
        Ok(allowed)
    }
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let this = self.clone();
        Box::pin(async move {
            let resolved = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            let allowed = this.select(name.as_str(), resolved)?;
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

struct Client {
    follow: reqwest::Client,
    stop: reqwest::Client,
    policy: OAuthAddressPolicy,
}

impl Client {
    fn new(base: &Url) -> Result<Self, reqwest::Error> {
        let policy = OAuthAddressPolicy::new(base);
        let resolver = Arc::new(Resolver {
            policy,
            proxy_hosts: proxy_hosts(
                PROXY_ENV_VARS
                    .iter()
                    .filter_map(|name| std::env::var(name).ok()),
            ),
        });
        let build = |redirect: Policy| {
            reqwest::Client::builder()
                .timeout(TIMEOUT)
                .redirect(redirect)
                .dns_resolver(resolver.clone())
                .build()
        };
        let follow = Policy::custom(move |attempt| {
            if !policy.allows_url(attempt.url()) {
                let error = disallowed(attempt.url());
                attempt.error(error)
            } else if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error(format!("登录请求跳转超过 {MAX_REDIRECTS} 次"))
            } else {
                attempt.follow()
            }
        });
        Ok(Self {
            follow: build(follow)?,
            stop: build(Policy::none())?,
            policy,
        })
    }
}

fn disallowed(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    tracing::warn!(host, "MCP 登录：地址是内网或保留地址，拒绝连接");
    format!("登录请求不连内网或保留地址 `{host}`")
}

impl OAuthHttpClient for Client {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let client = match request.redirect_policy {
                OAuthHttpRedirectPolicy::Follow => &self.follow,
                _ => &self.stop,
            };
            let request = reqwest::Request::try_from(request.request)?;
            if !self.policy.allows_url(request.url()) {
                return Err(disallowed(request.url()).into());
            }
            let mut response = client.execute(request).await?;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if chunk.len() > MAX_BODY - body.len() {
                    return Err(format!("登录响应超过 {MAX_BODY} 字节").into());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(http::Response::<reqwest::Body>::from(response).map(|_| body))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver(base: &str, proxies: &[&str]) -> Resolver {
        Resolver {
            policy: OAuthAddressPolicy::new(&Url::parse(base).unwrap()),
            proxy_hosts: proxy_hosts(proxies.iter().map(ToString::to_string)),
        }
    }

    fn select(resolver: &Resolver, host: &str, ips: &[&str]) -> Option<Vec<String>> {
        let resolved = ips
            .iter()
            .map(|ip| SocketAddr::new(ip.parse().unwrap(), 0))
            .collect();
        let allowed = resolver.select(host, resolved).ok()?;
        Some(allowed.iter().map(|addr| addr.ip().to_string()).collect())
    }

    #[test]
    fn fake_ip_answers_are_allowed_and_internal_ones_are_not() {
        let resolver = resolver("https://mcp.example.com/mcp", &[]);
        for ip in [
            "198.18.0.1",
            "198.18.44.119",
            "198.19.255.254",
            "93.184.216.34",
        ] {
            assert_eq!(
                select(&resolver, "auth.example.com", &[ip]),
                Some(vec![ip.to_string()]),
                "{ip}"
            );
        }
        for ip in [
            "10.0.0.9",
            "192.168.50.3",
            "172.16.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "::1",
            "fc00::1",
        ] {
            assert_eq!(select(&resolver, "auth.example.com", &[ip]), None, "{ip}");
        }
    }

    #[test]
    fn mixed_answers_keep_only_the_allowed_addresses() {
        let resolver = resolver("https://mcp.example.com/mcp", &[]);
        assert_eq!(
            select(&resolver, "auth.example.com", &["10.0.0.9", "198.18.0.7"]),
            Some(vec!["198.18.0.7".to_string()])
        );
    }

    #[test]
    fn a_proxy_host_may_be_internal() {
        let resolver = resolver("https://mcp.example.com/mcp", &["proxy.lan:7890"]);
        assert!(select(&resolver, "Proxy.LAN.", &["192.168.50.1"]).is_some());
        assert!(select(&resolver, "auth.example.com", &["192.168.50.1"]).is_none());
    }

    /// 放行只对解析结果：URL 里直接写 198.18 或内网地址的，仍按 rmcp 的规则拒。
    #[test]
    fn a_literal_reserved_address_is_refused() {
        let resolver = resolver("https://mcp.example.com/mcp", &[]);
        for url in ["http://198.18.0.1/token", "http://192.168.50.3/token"] {
            let parsed = Url::parse(url).unwrap();
            assert!(!resolver.policy.allows_url(&parsed), "{url}");
        }
    }
}

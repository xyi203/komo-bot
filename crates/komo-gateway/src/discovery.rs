//! 找到这个数据目录的 Gateway（`komo gateway start|status` 用）：发现文件说它在哪，`GET /healthz`
//! 说那里的是不是它。文件里的 `pid` 不参与判断：进程号会被复用，端口会被别人占。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use komo_kernel::protocol::PROTOCOL_VERSION;
use komo_kernel::protocol::http::{HealthResponse, LocalLinkResponse};

use crate::lock::{DISCOVERY_PATH, GatewayDiscovery};

/// 探活只问本机，卡住说明它不在正常工作。
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("没有发现文件 {path}：本机 Gateway 未运行")]
    Missing { path: PathBuf },
    #[error("发现文件 {path} 读不了：{message}")]
    Unreadable { path: PathBuf, message: String },
    #[error("{base_url} 上的 Gateway 没有响应：{message}")]
    Unreachable { base_url: String, message: String },
    #[error("{base_url} 上运行的是另一个实例（发现文件说 {expected}，它自称 {found}）")]
    InstanceMismatch {
        base_url: String,
        expected: String,
        found: String,
    },
    #[error("协议版本不符：这个 komo 是 {ours}，{base_url} 上的 Gateway 是 {theirs}")]
    ProtocolMismatch {
        base_url: String,
        ours: u32,
        theirs: u32,
    },
    #[error("{base_url} 上的 Gateway 守着 {found}，不是 {expected}")]
    DataDirMismatch {
        base_url: String,
        expected: String,
        found: String,
    },
    #[error("等了 {} 秒 Gateway 还没就绪：{last}", waited.as_secs())]
    Timeout { waited: Duration, last: String },
}

impl DiscoveryError {
    /// 「还没起来」。其余几种再等也不会变。
    pub fn is_not_running(&self) -> bool {
        matches!(self, Self::Missing { .. } | Self::Unreachable { .. })
    }
}

/// 核对通过的那个实例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    pub discovery: GatewayDiscovery,
    pub health: HealthResponse,
}

impl Discovered {
    pub fn base_url(&self) -> &str {
        self.discovery.base_url.trim_end_matches('/')
    }

    /// 一条打开就是已登录网页的一次性链接。
    pub async fn login_link(&self) -> Result<String, reqwest::Error> {
        let link: LocalLinkResponse = client()?
            .post(format!("{}/v1/auth/local-link", self.base_url()))
            .bearer_auth(self.discovery.token.as_deref().unwrap_or_default())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(format!("{}{}", self.base_url(), link.path))
    }
}

fn client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder().timeout(PROBE_TIMEOUT).build()
}

/// 读发现文件，核对健康状态与实例身份。
pub async fn discover(home: &Path) -> Result<Discovered, DiscoveryError> {
    let discovery = read(home)?;
    let unreachable = |error: reqwest::Error| DiscoveryError::Unreachable {
        base_url: discovery.base_url.clone(),
        message: error.to_string(),
    };
    let url = format!("{}/healthz", discovery.base_url.trim_end_matches('/'));
    let response = client()
        .map_err(unreachable)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(unreachable)?;
    let health = response.json().await.map_err(unreachable)?;
    check(discovery, health, home)
}

/// 等它就绪；超时带上最后一次失败的原文。
pub async fn wait_ready(home: &Path, timeout: Duration) -> Result<Discovered, DiscoveryError> {
    let started = Instant::now();
    loop {
        let last = match discover(home).await {
            Ok(found) => return Ok(found),
            Err(error) if error.is_not_running() => error.to_string(),
            Err(error) => return Err(error),
        };
        if started.elapsed() >= timeout {
            return Err(DiscoveryError::Timeout {
                waited: timeout,
                last,
            });
        }
        tokio::time::sleep(POLL).await;
    }
}

fn read(home: &Path) -> Result<GatewayDiscovery, DiscoveryError> {
    let path = home.join(DISCOVERY_PATH);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(DiscoveryError::Missing { path });
        }
        Err(error) => {
            return Err(DiscoveryError::Unreadable {
                path,
                message: error.to_string(),
            });
        }
    };
    serde_json::from_str(&text).map_err(|error| DiscoveryError::Unreadable {
        path,
        message: error.to_string(),
    })
}

fn check(
    discovery: GatewayDiscovery,
    health: HealthResponse,
    home: &Path,
) -> Result<Discovered, DiscoveryError> {
    let base_url = discovery.base_url.clone();
    if discovery.instance_id != health.instance_id {
        return Err(DiscoveryError::InstanceMismatch {
            base_url,
            expected: discovery.instance_id,
            found: health.instance_id,
        });
    }
    if health.protocol_version != PROTOCOL_VERSION {
        return Err(DiscoveryError::ProtocolMismatch {
            base_url,
            ours: PROTOCOL_VERSION,
            theirs: health.protocol_version,
        });
    }
    if !crate::service::units::same_home(Path::new(&health.data_dir), home) {
        return Err(DiscoveryError::DataDirMismatch {
            base_url,
            expected: home.display().to_string(),
            found: health.data_dir,
        });
    }
    Ok(Discovered { discovery, health })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discovery() -> GatewayDiscovery {
        GatewayDiscovery {
            instance_id: "inst-1".into(),
            base_url: "http://127.0.0.1:7777".into(),
            protocol_version: PROTOCOL_VERSION,
            version: None,
            pid: Some(4242),
            data_dir: None,
            token: None,
            started_at: None,
        }
    }

    fn health(instance: &str, protocol: u32, data_dir: &str) -> HealthResponse {
        HealthResponse {
            instance_id: instance.into(),
            version: "0.8.0".into(),
            protocol_version: protocol,
            started_at: "2026-09-16T08:00:00Z".parse().unwrap(),
            data_dir: data_dir.into(),
            public_url: None,
            telemetry: Default::default(),
        }
    }

    fn checked(health: HealthResponse) -> Result<Discovered, DiscoveryError> {
        check(discovery(), health, Path::new("/home/u/.komo"))
    }

    #[test]
    fn only_the_same_instance_protocol_and_data_dir_count_as_this_gateway() {
        checked(health("inst-1", PROTOCOL_VERSION, "/home/u/.komo/")).expect("尾斜杠不算不符");
        for (health, wanted) in [
            (
                health("inst-2", PROTOCOL_VERSION, "/home/u/.komo"),
                "另一个实例",
            ),
            (
                health("inst-1", PROTOCOL_VERSION + 1, "/home/u/.komo"),
                "协议版本不符",
            ),
            (
                health("inst-1", PROTOCOL_VERSION, "/srv/other"),
                "守着 /srv/other",
            ),
        ] {
            let error = checked(health).unwrap_err();
            assert!(error.to_string().contains(wanted), "{error}");
            assert!(!error.is_not_running(), "端口上有东西，但不是它：{error}");
        }
    }

    #[tokio::test]
    async fn a_missing_file_reads_as_not_running_and_waiting_says_so() {
        let home = tempfile::tempdir().unwrap();
        let error = discover(home.path()).await.unwrap_err();
        assert!(error.is_not_running(), "{error}");
        let error = wait_ready(home.path(), Duration::ZERO).await.unwrap_err();
        assert!(error.to_string().contains("未运行"), "{error}");
    }
}

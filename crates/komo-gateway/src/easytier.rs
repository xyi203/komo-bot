//! 手机直连（`docs/clients.md` §5.2）：`[easytier] enabled = true` 时拉起随 `komo` 一起装的
//! `komo-direct`（源码在仓库根的 `direct/`），它在里面跑 EasyTier。手机 App 登录后从 `/v1/direct` 拿到配置，经 `/v1/direct/relay` 接头，打洞成功就
//! 不再绕公开地址。接头是一条普通的双向字节流：往手机走 SSE，手机往回走 POST，两头接在一条 TCP 上。
//!
//! 直连只是另一条路：进来的请求转给**主监听**，登录、`Host`、`Origin` 都照常查，拿到网络密钥的人也只
//! 走得到登录页。密钥每次启动随机生成，不落盘，只发给登录过的人。

mod sidecar;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Mutex, watch};

use sidecar::{GRACE, Launch, Report, State};

/// 随 `komo` 一起装的程序名。
const BINARY: &str = "komo-direct";

/// 退出后隔多久再拉起来（秒），用完以后一直按最后一个。
const RETRY: [u64; 5] = [2, 5, 15, 30, 60];

/// Komo 在 EasyTier 里的地址。只在这个小网络里用，不会出现在哪台机器的网卡上。
const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 126, 0, 1);
const NETWORK: &str = "komo";

/// `GET /v1/direct` 给手机的。
#[derive(Clone, Serialize)]
pub struct DirectConfig {
    network: &'static str,
    secret: String,
    address: Ipv4Addr,
}

struct Running {
    config: DirectConfig,
    stop: watch::Sender<bool>,
    report: watch::Receiver<Report>,
    task: tokio::task::JoinHandle<()>,
}

pub struct EasyTier {
    /// 证书所在的目录。
    dir: PathBuf,
    bin: Option<PathBuf>,
    running: Mutex<Option<Running>>,
    /// 开着的接头：编号 → 往 EasyTier 写的那一半。
    uplinks: Uplinks,
}

type Uplinks = Arc<std::sync::Mutex<HashMap<String, Arc<Mutex<OwnedWriteHalf>>>>>;

/// 手机开着的一条接头。丢掉它（手机断了 SSE）就断开和 EasyTier 的连接。
pub struct Relay {
    pub id: String,
    pub down: OwnedReadHalf,
    uplinks: Uplinks,
}

impl Drop for Relay {
    fn drop(&mut self) {
        lock(&self.uplinks).remove(&self.id);
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl EasyTier {
    pub fn new(home: &Path, bin: Option<PathBuf>) -> Self {
        EasyTier {
            dir: home.join("runtime").join("easytier"),
            bin: bin.or_else(beside_komo),
            running: Mutex::default(),
            uplinks: Uplinks::default(),
        }
    }

    /// `listen` 是主监听实际绑定的地址。
    pub async fn start(&self, public_url: &str, listen: SocketAddr) {
        let Some(bin) = self.bin.clone().filter(|bin| bin.is_file()) else {
            tracing::warn!("找不到 komo-direct，手机直连没开起来");
            return;
        };
        let host = reqwest::Url::parse(public_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string));
        let Some(host) = host else { return };
        let mut target = listen;
        if target.ip().is_unspecified() {
            target.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
        let config = DirectConfig {
            network: NETWORK,
            secret: crate::lock::random_token(),
            address: ADDRESS,
        };
        let launch = Launch {
            bin,
            config: json!({
                "dir": self.dir,
                "network": config.network,
                "secret": config.secret,
                "address": config.address,
                "host": host,
                "target": format!("http://{target}"),
            }),
        };
        let (stop, stopped) = watch::channel(false);
        let (tell, report) = watch::channel(Report::default());
        let task = tokio::spawn(supervise(launch, tell, stopped));
        *self.running.lock().await = Some(Running {
            config,
            stop,
            report,
            task,
        });
    }

    pub async fn stop(&self) {
        if let Some(Running { stop, mut task, .. }) = self.running.lock().await.take() {
            let _ = stop.send(true);
            let waited = tokio::time::timeout(GRACE + Duration::from_secs(1), &mut task);
            if waited.await.is_err() {
                task.abort();
            }
        }
    }

    /// 手机要的配置；没开、或证书还没办好时没有。
    pub async fn config(&self) -> Option<DirectConfig> {
        let running = self.running.lock().await;
        let running = running.as_ref()?;
        let ready = running.report.borrow().state == State::Ready;
        ready.then(|| running.config.clone())
    }

    /// `komo-direct` 回答证书核对的地方，如 `http://127.0.0.1:5000`。证书办好之前就要用。
    pub async fn helper(&self) -> Option<String> {
        let running = self.running.lock().await;
        let url = running.as_ref()?.report.borrow().url.clone();
        (!url.is_empty()).then_some(url)
    }

    /// 给一台手机开一条接头。没开直连时没有。
    pub async fn open_relay(&self) -> Option<Relay> {
        let at = {
            let running = self.running.lock().await;
            running.as_ref()?.report.borrow().relay.clone()
        };
        let (down, up) = TcpStream::connect(at).await.ok()?.into_split();
        let id = crate::lock::random_token();
        lock(&self.uplinks).insert(id.clone(), Arc::new(Mutex::new(up)));
        Some(Relay {
            id,
            down,
            uplinks: Arc::clone(&self.uplinks),
        })
    }

    /// 手机往一条接头里发的。接头已经断了时是 `false`。
    pub async fn send(&self, id: &str, data: &[u8]) -> bool {
        let up = lock(&self.uplinks).get(id).cloned();
        match up {
            Some(up) => up.lock().await.write_all(data).await.is_ok(),
            None => false,
        }
    }
}

fn beside_komo() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(BINARY))
}

/// 进程退了就再拉起来，直到 Gateway 停机。
async fn supervise(
    launch: Launch,
    tell: watch::Sender<Report>,
    mut stopped: watch::Receiver<bool>,
) {
    let mut failures = 0;
    while !*stopped.borrow() {
        let mut was_ready = false;
        let mut quit = stopped.clone();
        let ended = launch
            .run(
                async move {
                    let _ = quit.wait_for(|stop| *stop).await;
                },
                |report| {
                    match report.state {
                        State::Ready => {
                            was_ready = true;
                            tracing::info!("手机直连就绪");
                        }
                        _ if !report.message.is_empty() => {
                            tracing::warn!(message = %report.message, "手机直连还不能用");
                        }
                        _ => {}
                    }
                    tell.send_replace(report);
                },
            )
            .await;
        if *stopped.borrow() {
            return;
        }
        if was_ready {
            failures = 0;
        }
        tell.send_replace(Report::default());
        let wait = RETRY[failures.min(RETRY.len() - 1)];
        failures += 1;
        tracing::warn!(error = ?ended.err(), wait, "手机直连退出，稍后重启");
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = stopped.wait_for(|stop| *stop) => return,
        }
    }
}

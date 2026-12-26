//! 设置里的 Tailscale 开关：手机等设备经 Tailscale 直接打开 Komo，不用登录链接。
//!
//! 电脑上装着 Tailscale 应用，Komo 只调它的命令行：`tailscale serve` 给出一个只有自己 tailnet 能到的
//! https 地址，转到这里**单独开的一个回环监听**；主监听（`[gateway] listen`）的行为一点不变。
//!
//! `tailscale serve` 会带上 `Tailscale-User-Login`，但请求头谁都能写，所以一个请求要同时满足（[`gate`]）：
//!
//! 1. **路径以一段随机密钥开头**。密钥只写在 serve 的转发目标里（`http://127.0.0.1:端口/<密钥>`），
//!    tailscaled 转发时拼上；本机别的程序、别的反向代理直接连这个端口，没有密钥就是 404。
//!    看得到密钥的只有能读 serve 配置或 `runtime/tailscale.json`（0600）的人；Linux 上本机其他用户也能
//!    读 serve 配置，多人共用的 Linux 主机不要打开；
//! 2. **`Host` 是这台电脑的 tailnet 名字**；
//! 3. **账号等于打开开关时这台电脑登录的那个**。它存下来，不跟着应用里换账号走；
//! 4. **不是 Funnel 来的**。公网请求没有账号头，另带 `Tailscale-Funnel-Request`，一律 403，静态文件也不给。
//!
//! 开着与否、账号、密钥存在 `runtime/tailscale.json`，不进 `config.toml`：它决定谁能进来，而 `edit`
//! 工具写不了运行时状态。

mod cli;
mod gate;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use komo_kernel::protocol::http::{ErrorCode, TailscaleApp, TailscaleProblem, TailscaleStatus};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, watch};

use crate::http::error::ApiFailure;
use cli::{Applied, Cli, Machine};

/// 按顺序挑第一个没被占用的 https 端口：443 的地址最短，别的程序占着就往后。
const HTTPS_PORTS: [u16; 3] = [443, 8443, 10000];

/// 入口核对过的来人。只有 [`gate`] 会把它放进请求扩展。
#[derive(Debug, Clone)]
pub struct TailscaleCaller {
    pub login: String,
}

/// `runtime/tailscale.json`。关掉以后密钥与端口还留着：再开时认得出自己上次配的那一条。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    enabled: bool,
    login: String,
    /// 不带结尾的点。
    dns_name: String,
    https_port: u16,
    local_port: u16,
    secret: String,
}

impl Saved {
    fn url(&self) -> String {
        match self.https_port {
            443 => format!("https://{}", self.dns_name),
            port => format!("https://{}:{port}", self.dns_name),
        }
    }

    /// serve 的转发目标。
    fn target(&self) -> String {
        format!("http://127.0.0.1:{}/{}", self.local_port, self.secret)
    }
}

/// 开着的那个监听。丢掉或 `stop` 都会让它停止接受请求，并掐断还开着的事件流。
struct Listening {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    /// 同一张路由表；[`Tailscale::start`] 给，[`Tailscale::stop`] 拿走（它反过来持有 `Tailscale`）。
    router: Option<Router>,
    saved: Option<Saved>,
    listening: Option<Listening>,
}

pub struct Tailscale {
    path: PathBuf,
    cli: Cli,
    main_listen: SocketAddr,
    /// 开、关、开机补配一次只做一件。
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for Tailscale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tailscale").finish_non_exhaustive()
    }
}

impl Tailscale {
    pub fn new(home: &Path, cli: Option<PathBuf>, main_listen: SocketAddr) -> Self {
        Tailscale {
            path: home.join("runtime/tailscale.json"),
            cli: Cli::new(cli),
            main_listen,
            inner: Mutex::default(),
        }
    }

    /// Gateway 起来时调一次：上次开着就把监听接着开起来，再在后台核对 serve 那一条还在不在
    /// （开机时 Tailscale 可能比 Komo 起得晚，所以隔一会儿再试）。
    pub async fn start(self: &Arc<Self>, router: Router) {
        let mut inner = self.inner.lock().await;
        inner.router = Some(router);
        inner.saved = read_saved(&self.path);
        let Some(mut saved) = inner.saved.clone().filter(|saved| saved.enabled) else {
            return;
        };
        if let Err(error) = self.listen(&mut inner, &mut saved).await {
            tracing::warn!(%error, "Tailscale 入口没开起来");
            return;
        }
        inner.saved = Some(saved);
        drop(inner);
        let service = Arc::downgrade(self);
        tokio::spawn(async move {
            for wait in [0, 5, 15, 30, 60, 120, 300, 600] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let Some(service) = service.upgrade() else {
                    return;
                };
                if service.restore().await {
                    return;
                }
            }
        });
    }

    /// Gateway 停机：关监听、放开路由表。serve 那一条留着，下次起来接着用。
    pub async fn stop(&self) {
        let mut inner = self.inner.lock().await;
        inner.router = None;
        close(&mut inner).await;
    }

    /// 核对一次；返回是不是不用再试了。
    async fn restore(&self) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(saved) = inner.saved.clone().filter(|saved| saved.enabled) else {
            return true;
        };
        if inner.listening.is_none() {
            return true;
        }
        let Some((bin, machine)) = self.ready().await else {
            return false;
        };
        if !machine.is(&saved) {
            tracing::warn!("Tailscale 换了账号或电脑名，Komo 的开关要重新打开一次");
            return true;
        }
        let Ok(config) = self.cli.serve_config(&bin).await else {
            return false;
        };
        if config.serves(&saved) {
            // 开机换过本机端口的话，文件里的也跟上。
            return self.save(&mut inner, saved).is_ok();
        }
        // 端口后来被别的程序占了就不抢，设置里会显示「没有接上」。
        if !config.available(saved.https_port, &saved) {
            return true;
        }
        match self.cli.serve(&bin, &saved).await {
            Ok(Applied::Done) => self.save(&mut inner, saved).is_ok(),
            Ok(Applied::Consent(_)) => true,
            Err(error) => {
                tracing::warn!(%error, "Tailscale 没有接上");
                false
            }
        }
    }

    pub async fn status(&self) -> TailscaleStatus {
        let saved = self.inner.lock().await.saved.clone();
        let saved = saved.filter(|saved| saved.enabled);
        let found = self.cli.find().await;
        let (app, machine) = match &found {
            None => (TailscaleApp::Missing, None),
            Some((_, state)) => state.app(),
        };
        let mut status = TailscaleStatus {
            app,
            enabled: saved.is_some(),
            url: saved.as_ref().map(Saved::url),
            login: saved
                .as_ref()
                .map(|saved| saved.login.clone())
                .or_else(|| machine.and_then(|machine| machine.login.clone())),
            consent_url: None,
            problem: None,
        };
        if let (Some(saved), Some(machine), Some((bin, _))) = (&saved, machine, &found) {
            status.problem = if !machine.is(saved) {
                Some(TailscaleProblem::AccountChanged)
            } else {
                match self.cli.serve_config(bin).await {
                    Ok(config) if !config.serves(saved) => Some(TailscaleProblem::NotServing),
                    Ok(config) if config.public(saved) => Some(TailscaleProblem::Public),
                    Ok(_) => None,
                    Err(error) => {
                        tracing::warn!(%error, "读不到 Tailscale 的转发配置");
                        Some(TailscaleProblem::NotServing)
                    }
                }
            };
        }
        status
    }

    /// 打开：认准当前账号 → 开本机监听 → 让 Tailscale 转过来 → 存盘。哪步不成就当没开。
    pub async fn enable(&self) -> Result<TailscaleStatus, ApiFailure> {
        {
            let mut inner = self.inner.lock().await;
            let Some((bin, state)) = self.cli.find().await else {
                return Err(conflict("这台电脑上没有找到 Tailscale，先装好并登录"));
            };
            let machine = match state.app() {
                (TailscaleApp::Ready, Some(machine)) => machine,
                (TailscaleApp::SignedOut, _) => {
                    return Err(conflict("Tailscale 还没有登录，先在它的应用里登录"));
                }
                _ => return Err(conflict("Tailscale 没有在运行或没有连接，先打开它")),
            };
            // 带标签的设备不属于任何人，没有「自己的账号」可认。
            let Some(login) = machine.login.clone() else {
                return Err(conflict(
                    "这台电脑在 Tailscale 里是带标签（tag）的设备，不属于某个账号，不能打开",
                ));
            };
            let previous = inner.saved.clone();
            let mut saved = Saved {
                enabled: true,
                login,
                dns_name: machine.dns_name.clone(),
                https_port: 0,
                local_port: previous.as_ref().map_or(0, |saved| saved.local_port),
                secret: previous
                    .as_ref()
                    .map_or_else(|| crate::lock::random_token(), |saved| saved.secret.clone()),
            };
            let config = self.cli.serve_config(&bin).await.map_err(conflict)?;
            saved.https_port = HTTPS_PORTS
                .into_iter()
                .find(|port| config.available(*port, &saved))
                .ok_or_else(|| {
                    conflict("Tailscale 的 443、8443、10000 端口都被别的服务占用了，先腾出一个")
                })?;
            self.listen(&mut inner, &mut saved)
                .await
                .map_err(|error| ApiFailure::new(ErrorCode::Internal, error))?;
            let applied = match self.cli.serve(&bin, &saved).await {
                // 命令说成了还不算，配置里真有、而且没放到公网，才算。
                Ok(Applied::Done) => match self.cli.serve_config(&bin).await {
                    Ok(config) if config.serves(&saved) && !config.public(&saved) => {
                        Ok(Applied::Done)
                    }
                    Ok(config) => {
                        // 配成了别的样子（比如仍在公网上）：是自己那一条就收回来。
                        if config.available(saved.https_port, &saved) {
                            let _ = self.cli.unserve(&bin, saved.https_port).await;
                        }
                        Err("Tailscale 没有保存这次设置，请再试一次".to_string())
                    }
                    Err(error) => Err(error),
                },
                other => other,
            };
            match applied {
                Ok(Applied::Done) => self.save(&mut inner, saved)?,
                Ok(Applied::Consent(url)) => {
                    self.turned_off(&mut inner, saved).await?;
                    return Ok(TailscaleStatus {
                        app: TailscaleApp::Ready,
                        enabled: false,
                        url: None,
                        login: machine.login.clone(),
                        consent_url: Some(url),
                        problem: None,
                    });
                }
                Err(error) => {
                    self.turned_off(&mut inner, saved).await?;
                    return Err(conflict(error));
                }
            }
        }
        Ok(self.status().await)
    }

    /// 关掉：先关自己的入口（这一步一定成，已经打开的页面立刻断开），再去掉 Tailscale 里那一条。
    pub async fn disable(&self) -> Result<TailscaleStatus, ApiFailure> {
        {
            let mut inner = self.inner.lock().await;
            if let Some(saved) = inner.saved.clone() {
                self.turned_off(&mut inner, saved.clone()).await?;
                if let Some((bin, machine)) = self.ready().await
                    && machine.dns_name == saved.dns_name
                    && let Ok(config) = self.cli.serve_config(&bin).await
                    && config.serves(&saved)
                    && let Err(error) = self.cli.unserve(&bin, saved.https_port).await
                {
                    // 留着的那一条指向一个已经关掉的端口，进不来；下次打开会认出来接着用。
                    tracing::warn!(%error, "Tailscale 里的转发没去掉");
                }
            }
        }
        Ok(self.status().await)
    }

    async fn turned_off(&self, inner: &mut Inner, saved: Saved) -> Result<(), ApiFailure> {
        close(inner).await;
        self.save(
            inner,
            Saved {
                enabled: false,
                ..saved
            },
        )
    }

    async fn ready(&self) -> Option<(PathBuf, Machine)> {
        let (bin, state) = self.cli.find().await?;
        match state.app() {
            (TailscaleApp::Ready, Some(machine)) => Some((bin, machine.clone())),
            _ => None,
        }
    }

    /// 换上按 `saved` 开的监听。上次的端口被占了就换一个，写回 `saved`。
    async fn listen(&self, inner: &mut Inner, saved: &mut Saved) -> Result<(), String> {
        close(inner).await;
        let router = inner.router.clone().ok_or("Gateway 正在停机")?;
        let listener = match TcpListener::bind(("127.0.0.1", saved.local_port)).await {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|error| format!("开不了本机端口：{error}"))?,
        };
        saved.local_port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let (stop, stopped) = watch::channel(false);
        let app = gate::wrap(router, saved, self.main_listen, stopped.clone());
        let task = tokio::spawn(async move {
            let serving = axum::serve(listener, app).with_graceful_shutdown(gate::until(stopped));
            if let Err(error) = serving.await {
                tracing::error!(%error, "Tailscale 入口退出");
            }
        });
        inner.listening = Some(Listening { stop, task });
        Ok(())
    }

    fn save(&self, inner: &mut Inner, saved: Saved) -> Result<(), ApiFailure> {
        write_saved(&self.path, &saved).map_err(|error| {
            ApiFailure::new(
                ErrorCode::Internal,
                format!("写不了 {}：{error}", self.path.display()),
            )
        })?;
        inner.saved = Some(saved);
        Ok(())
    }
}

/// 停掉监听并等它让出端口；个别连接不肯走也不多等（入口已经一律拒绝）。
async fn close(inner: &mut Inner) {
    if let Some(Listening { stop, task }) = inner.listening.take() {
        let _ = stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    }
}

fn conflict(message: impl Into<String>) -> ApiFailure {
    ApiFailure::new(ErrorCode::Conflict, message)
}

fn read_saved(path: &Path) -> Option<Saved> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Saved>(&text) {
        Ok(saved) if !saved.secret.is_empty() => Some(saved),
        _ => {
            tracing::warn!(path = %path.display(), "Tailscale 开关的记录读不懂，当作关着");
            None
        }
    }
}

/// 先写 0600 的临时文件再改名。
fn write_saved(path: &Path, saved: &Saved) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("json.partial");
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(serde_json::to_string_pretty(saved)?.as_bytes())?;
    std::fs::rename(&temp, path)
}

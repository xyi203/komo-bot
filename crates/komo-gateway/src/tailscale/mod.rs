//! 设置里的 Tailscale 开关：手机等设备经 Tailscale 直接打开 Komo，不用登录链接，电脑上也不用装 Tailscale。
//!
//! 开着时拉起随 `komo` 一起装的 `komo-tailscale`（源码在仓库根的 `tailscale/`），它让 Komo 自己作为一台
//! 设备加入用户的 tailnet，把 https 请求转到这里**单独开的一个回环监听**；主监听（`[gateway] listen`）的
//! 行为一点不变。登录在它给的 Tailscale 网页上完成，Komo 不经手密码。
//!
//! 请求头谁都能写，所以一个请求要同时满足（[`gate`]）：
//!
//! 1. **带着这次启动随机生成的密钥**。密钥只经标准输入交给 `komo-tailscale`，不落盘、不进命令行，
//!    本机别的程序直接连这个端口就是 404；
//! 2. **`Host` 是 Komo 在 tailnet 里的名字**；
//! 3. **账号等于 Komo 这台设备登录的那个**。账号由 `komo-tailscale` 按连接向 Tailscale 问，来人自己写的不算。
//!
//! 开着与否、上次的账号存在 `runtime/tailscale.json`，登录状态在 `runtime/tailscale/`（目录 0700）。都不进
//! `config.toml`：它们决定谁能进来，而 `edit` 工具写不了运行时状态。

mod gate;
mod sidecar;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use komo_kernel::protocol::http::{ErrorCode, TailscalePhase, TailscaleStatus};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, watch};

use crate::http::error::ApiFailure;
use sidecar::{Launch, Report, State};

/// 随 `komo` 一起装的程序名。
const BINARY: &str = "komo-tailscale";

/// 出错退出后隔多久再拉起来（秒），用完以后一直按最后一个。
const RETRY: [u64; 5] = [2, 5, 15, 30, 60];

/// 入口核对过的来人。只有 [`gate`] 会把它放进请求扩展。
#[derive(Debug, Clone)]
pub struct TailscaleCaller {
    pub login: String,
}

/// `runtime/tailscale.json`。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    enabled: bool,
    /// 上次登录的账号；没登录过、或退出登录以后是空的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<String>,
}

/// 开着的那一份：监听、`komo-tailscale` 进程和看着它的任务。
struct Running {
    stop: watch::Sender<bool>,
    report: watch::Receiver<Report>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    /// 同一张路由表；[`Tailscale::start`] 给，[`Tailscale::stop`] 拿走（它反过来持有 `Tailscale`）。
    router: Option<Router>,
    running: Option<Running>,
}

pub struct Tailscale {
    record: Record,
    /// 登录状态所在的目录。
    dir: PathBuf,
    bin: PathBuf,
    /// 开、关、退出登录一次只做一件。
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for Tailscale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tailscale").finish_non_exhaustive()
    }
}

impl Tailscale {
    /// `bin` 是 `komo-tailscale` 的位置，测试注入；`None` = 与 `komo` 同目录的那个。
    pub fn new(home: &Path, bin: Option<PathBuf>) -> Self {
        let runtime = home.join("runtime");
        Tailscale {
            record: Record::open(runtime.join("tailscale.json")),
            dir: runtime.join("tailscale"),
            bin: bin.or_else(beside_komo).unwrap_or_else(|| BINARY.into()),
            inner: Mutex::default(),
        }
    }

    /// Gateway 起来时调一次：上次开着就接着开。
    pub async fn start(&self, router: Router) {
        let mut inner = self.inner.lock().await;
        inner.router = Some(router);
        if self.record.get().enabled
            && self.bin.is_file()
            && let Err(error) = self.launch(&mut inner).await
        {
            tracing::warn!(%error, "Tailscale 入口没开起来");
        }
    }

    /// Gateway 停机：关监听和进程、放开路由表。开关的状态留着，下次起来接着用。
    pub async fn stop(&self) {
        let mut inner = self.inner.lock().await;
        inner.router = None;
        close(&mut inner).await;
    }

    pub async fn status(&self) -> TailscaleStatus {
        self.describe(&*self.inner.lock().await)
    }

    fn describe(&self, inner: &Inner) -> TailscaleStatus {
        let saved = self.record.get();
        let mut status = TailscaleStatus {
            phase: TailscalePhase::Off,
            enabled: saved.enabled,
            url: None,
            login: saved.login,
            action_url: None,
            message: None,
        };
        if !self.bin.is_file() {
            status.phase = TailscalePhase::Missing;
        } else if saved.enabled {
            match &inner.running {
                Some(running) => {
                    let report = running.report.borrow().clone();
                    report.describe(&mut status);
                }
                None => status.phase = TailscalePhase::Failed,
            }
        }
        status
    }

    /// 打开：马上返回，登录和办证书的进展看 [`Self::status`]。开着再开一次只在出错时重来。
    pub async fn enable(&self) -> Result<TailscaleStatus, ApiFailure> {
        let mut inner = self.inner.lock().await;
        if !self.bin.is_file() {
            return Err(ApiFailure::new(
                ErrorCode::Conflict,
                format!("找不到 {}，重新安装一次 Komo", self.bin.display()),
            ));
        }
        let working = inner
            .running
            .as_ref()
            .is_some_and(|running| running.report.borrow().state != State::Failed);
        if !working {
            self.launch(&mut inner).await.map_err(internal)?;
        }
        if let Err(error) = self.record.update(|saved| saved.enabled = true) {
            close(&mut inner).await;
            return Err(internal(error));
        }
        Ok(self.describe(&inner))
    }

    /// 关掉：入口和进程一起停，已经打开的页面立刻断开。登录还留着，再开不用重新登录。
    pub async fn disable(&self) -> Result<TailscaleStatus, ApiFailure> {
        let mut inner = self.inner.lock().await;
        close(&mut inner).await;
        self.record
            .update(|saved| saved.enabled = false)
            .map_err(internal)?;
        Ok(self.describe(&inner))
    }

    /// 退出登录：关掉，再把这台设备从 tailnet 注销。注销后目录里只剩认得出这台机器的标识，留着它，
    /// 重新登录时还是原来的名字和地址；没能注销就把目录整个删掉，免得还能凭它连上。
    pub async fn sign_out(&self) -> Result<TailscaleStatus, ApiFailure> {
        let mut inner = self.inner.lock().await;
        close(&mut inner).await;
        let mut message = None;
        if self.dir.is_dir()
            && let Err(error) = sidecar::logout(&self.bin, &self.dir).await
        {
            tracing::warn!(%error, "没能在 Tailscale 注销这台设备");
            tokio::fs::remove_dir_all(&self.dir)
                .await
                .map_err(|error| internal(format!("删不掉 {}：{error}", self.dir.display())))?;
            message = Some(
                "这台电脑上已经退出，但没能通知 Tailscale。可以到 Tailscale 的设备页删掉 komo。"
                    .to_string(),
            );
        }
        self.record
            .update(|saved| *saved = Saved::default())
            .map_err(internal)?;
        let mut status = self.describe(&inner);
        status.message = message;
        Ok(status)
    }

    /// 换上一份新的：开监听，再由后台任务拉起进程、跟着它报的状态走。
    async fn launch(&self, inner: &mut Inner) -> Result<(), String> {
        close(inner).await;
        let router = inner.router.clone().ok_or("Gateway 正在停机")?;
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|error| format!("开不了本机端口：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let secret = crate::lock::random_token();
        let (stop, stopped) = watch::channel(false);
        let (tell, report) = watch::channel(Report::default());
        let app = gate::wrap(router, &secret, report.clone(), stopped.clone());
        let launch = Launch {
            bin: self.bin.clone(),
            dir: self.dir.clone(),
            target: format!("http://127.0.0.1:{port}"),
            secret,
        };
        let record = self.record.clone();
        let task = tokio::spawn(async move {
            let serving =
                axum::serve(listener, app).with_graceful_shutdown(gate::until(stopped.clone()));
            let serving = async {
                if let Err(error) = serving.await {
                    tracing::error!(%error, "Tailscale 入口退出");
                }
            };
            tokio::join!(serving, supervise(launch, tell, record, stopped));
        });
        inner.running = Some(Running { stop, report, task });
        Ok(())
    }
}

/// 进程退了就再拉起来，直到开关关掉。
async fn supervise(
    launch: Launch,
    tell: watch::Sender<Report>,
    record: Record,
    stopped: watch::Receiver<bool>,
) {
    let mut failures = 0;
    while !*stopped.borrow() {
        let mut was_ready = false;
        let ended = launch
            .run(gate::until(stopped.clone()), |report| {
                if report.state == State::Ready {
                    was_ready = true;
                    if let Err(error) =
                        record.update(|saved| saved.login = Some(report.login.clone()))
                    {
                        tracing::warn!(%error, "没记下 Tailscale 账号");
                    }
                }
                // 出错重试时又从 starting 走起，先留着错误给人看。
                let retrying =
                    report.state == State::Starting && tell.borrow().state == State::Failed;
                if !retrying {
                    tell.send_replace(report);
                }
            })
            .await;
        if *stopped.borrow() {
            return;
        }
        if was_ready {
            failures = 0;
        }
        let known = tell.borrow().state == State::Failed && ended.is_ok();
        if !known {
            let message = match ended {
                Ok(()) => "komo-tailscale 意外退出，正在重试".to_string(),
                Err(error) => error,
            };
            tracing::warn!(%message, "Tailscale 断开");
            tell.send_replace(Report::failed(message));
        }
        let wait = RETRY[failures.min(RETRY.len() - 1)];
        failures += 1;
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(wait)) => {}
            () = gate::until(stopped.clone()) => return,
        }
    }
}

/// 停掉并等它收尾；个别连接不肯走也不多等（入口已经一律拒绝，进程随任务一起结束）。
async fn close(inner: &mut Inner) {
    if let Some(Running { stop, mut task, .. }) = inner.running.take() {
        let _ = stop.send(true);
        let waited = tokio::time::timeout(sidecar::GRACE + Duration::from_secs(1), &mut task);
        if waited.await.is_err() {
            task.abort();
        }
    }
}

fn beside_komo() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(BINARY))
}

fn internal(message: impl Into<String>) -> ApiFailure {
    ApiFailure::new(ErrorCode::Internal, message)
}

/// `runtime/tailscale.json` 和它在内存里的那一份。
#[derive(Clone)]
struct Record {
    path: PathBuf,
    saved: Arc<std::sync::Mutex<Saved>>,
}

impl Record {
    fn open(path: PathBuf) -> Self {
        let saved = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, path = %path.display(), "Tailscale 开关的记录读不懂，当作关着");
                Saved::default()
            }),
            Err(_) => Saved::default(),
        };
        Record {
            path,
            saved: Arc::new(std::sync::Mutex::new(saved)),
        }
    }

    fn get(&self) -> Saved {
        self.saved.lock().expect("不会中毒").clone()
    }

    fn update(&self, change: impl FnOnce(&mut Saved)) -> Result<(), String> {
        let mut saved = self.saved.lock().expect("不会中毒");
        let mut next = saved.clone();
        change(&mut next);
        if next != *saved {
            write_private(&self.path, &next)
                .map_err(|error| format!("写不了 {}：{error}", self.path.display()))?;
            *saved = next;
        }
        Ok(())
    }
}

/// 先写 0600 的临时文件再改名。
fn write_private(path: &Path, saved: &Saved) -> std::io::Result<()> {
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

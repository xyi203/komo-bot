//! 拉起 `komo-tailscale` 并跟它说话：标准输入第一行是配置，标准输出一行一个状态，关掉标准输入它就退出。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use komo_kernel::protocol::http::{TailscalePhase, TailscaleStatus};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// 请它退出以后最多等这么久，再不走就杀掉。
pub(super) const GRACE: Duration = Duration::from_secs(3);

const LOGOUT_LIMIT: Duration = Duration::from_secs(15);

/// Komo 在 tailnet 里的设备名。不带电脑名：https 证书的名字会进公开记录。
const HOSTNAME: &str = "komo";

/// 只把用得上的环境变量交给它，模型密钥之类留在 Gateway。
const ENV: [&str; 17] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    // 自建控制端（headscale）。
    "TS_CONTROL_URL",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    #[default]
    Starting,
    SignIn,
    Approval,
    Https,
    Certificate,
    Ready,
    Failed,
}

/// `komo-tailscale` 的一行输出。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(super) struct Report {
    pub state: State,
    /// 要用户去打开的网页。
    pub url: String,
    /// Komo 在 tailnet 里的完整名字，小写、不带结尾的点。
    pub name: String,
    /// Komo 这台设备登录的账号。
    pub login: String,
    pub message: String,
}

impl Report {
    pub(super) fn failed(message: String) -> Self {
        Report {
            state: State::Failed,
            message,
            ..Report::default()
        }
    }

    pub(super) fn describe(self, status: &mut TailscaleStatus) {
        let some = |text: String| (!text.is_empty()).then_some(text);
        status.phase = match self.state {
            State::Starting => TailscalePhase::Starting,
            State::SignIn => TailscalePhase::SignIn,
            State::Approval => TailscalePhase::Approval,
            State::Https => TailscalePhase::Https,
            State::Certificate => TailscalePhase::Certificate,
            State::Ready => TailscalePhase::Ready,
            State::Failed => TailscalePhase::Failed,
        };
        if self.state == State::Ready {
            status.url = Some(format!("https://{}", self.name));
        }
        if let Some(login) = some(self.login) {
            status.login = Some(login);
        }
        // 网页会把它做成链接，别的协议不给。
        status.action_url =
            some(self.url).filter(|url| url.starts_with("https://") || url.starts_with("http://"));
        status.message = some(self.message);
    }
}

pub(super) struct Launch {
    pub bin: PathBuf,
    pub dir: PathBuf,
    /// 请求转去哪。
    pub target: String,
    pub secret: String,
}

impl Launch {
    /// 跑到它退出，或者 `stopped` 了、请它退出为止。
    pub(super) async fn run(
        &self,
        stopped: impl Future<Output = ()>,
        mut tell: impl FnMut(Report),
    ) -> Result<(), String> {
        let config = json!({
            "dir": self.dir,
            "hostname": HOSTNAME,
            "target": self.target,
            "secret": self.secret,
        });
        let (mut child, stdin) = spawn(&self.bin, &config).await?;
        let mut lines = BufReader::new(child.stdout.take().expect("接了标准输出")).lines();
        tokio::pin!(stopped);
        loop {
            tokio::select! {
                () = &mut stopped => {
                    drop(stdin);
                    if tokio::time::timeout(GRACE, child.wait()).await.is_err() {
                        let _ = child.kill().await;
                    }
                    return Ok(());
                }
                line = lines.next_line() => match line {
                    Ok(Some(line)) => match serde_json::from_str(&line) {
                        Ok(report) => tell(report),
                        Err(error) => tracing::warn!(%error, "看不懂 komo-tailscale 的输出"),
                    },
                    // 输出断了就是退了，或者快退了。
                    _ => {
                        let _ = child.kill().await;
                        return Ok(());
                    }
                },
            }
        }
    }
}

/// 把 `dir` 里登录着的那台设备从 tailnet 注销。
pub(super) async fn logout(bin: &Path, dir: &Path) -> Result<(), String> {
    let config = json!({ "dir": dir, "hostname": HOSTNAME, "logout": true });
    let (mut child, _stdin) = spawn(bin, &config).await?;
    match tokio::time::timeout(LOGOUT_LIMIT, child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(format!("komo-tailscale 退出：{status}")),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => {
            let _ = child.kill().await;
            Err("等了太久".into())
        }
    }
}

async fn spawn(bin: &Path, config: &Value) -> Result<(Child, ChildStdin), String> {
    let failed = |error: std::io::Error| format!("启动不了 {}：{error}", bin.display());
    let mut child = Command::new(bin)
        .env_clear()
        .envs(
            ENV.iter()
                .filter_map(|name| Some((name, std::env::var_os(name)?))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    let mut errors = BufReader::new(child.stderr.take().expect("接了标准错误")).lines();
    tokio::spawn(async move {
        while let Ok(Some(line)) = errors.next_line().await {
            tracing::warn!(target: "komo_tailscale", "{line}");
        }
    });
    let mut stdin = child.stdin.take().expect("接了标准输入");
    stdin
        .write_all(format!("{config}\n").as_bytes())
        .await
        .map_err(failed)?;
    Ok((child, stdin))
}

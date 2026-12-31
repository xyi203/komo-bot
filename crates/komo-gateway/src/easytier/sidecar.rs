//! 拉起 `komo-direct` 并跟它说话：标准输入第一行是配置，标准输出一行一个状态，关掉标准输入它就退出。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// 请它退出以后最多等这么久，再不走就杀掉。
pub(super) const GRACE: Duration = Duration::from_secs(3);

/// 只把用得上的环境变量交给它，模型密钥之类留在 Gateway。
const ENV: [&str; 16] = [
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
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    #[default]
    Starting,
    Certificate,
    Ready,
    Failed,
}

/// `komo-direct` 的一行输出。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(super) struct Report {
    pub state: State,
    /// 回答证书核对的地方，如 `http://127.0.0.1:5000`。
    pub url: String,
    /// EasyTier 接头点在回环上的地址，如 `127.0.0.1:5000`。
    pub relay: String,
    pub message: String,
}

pub(super) struct Launch {
    pub bin: PathBuf,
    /// 标准输入的第一行。
    pub config: Value,
}

impl Launch {
    /// 跑到它退出，或者 `stopped` 了、请它退出为止。
    pub(super) async fn run(
        &self,
        stopped: impl Future<Output = ()>,
        mut tell: impl FnMut(Report),
    ) -> Result<(), String> {
        let (mut child, stdin) = spawn(&self.bin, &self.config).await?;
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
                        Err(error) => tracing::warn!(%error, "看不懂 komo-direct 的输出"),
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
            tracing::warn!(target: "komo_direct", "{line}");
        }
    });
    let mut stdin = child.stdin.take().expect("接了标准输入");
    stdin
        .write_all(format!("{config}\n").as_bytes())
        .await
        .map_err(failed)?;
    Ok((child, stdin))
}

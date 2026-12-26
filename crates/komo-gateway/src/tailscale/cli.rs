//! 调 `tailscale` 命令行。只用公开的命令与 `--json` 输出。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use komo_kernel::protocol::http::TailscaleApp;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use super::Saved;

/// 先按 PATH 找，再试常见安装位置：由 launchd 拉起的 Gateway，PATH 里往往没有 Homebrew。
const PLACES: [&str; 5] = [
    "tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/usr/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];
const READ_TIMEOUT: Duration = Duration::from_secs(8);
/// `serve` 要等用户去网页上同意时会一直挂着；同意页的地址一打印出来就不等了，这里只是兜底。
const SERVE_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct Cli {
    places: Vec<PathBuf>,
}

/// `tailscale serve` 的结果。
pub(super) enum Applied {
    Done,
    /// 要先在这个页面上开启 HTTPS。
    Consent(String),
}

/// 找到的 Tailscale 现在怎样。
pub(super) enum State {
    /// 命令在，但问不到状态（应用没开）。
    Unreachable,
    Known {
        backend: String,
        machine: Machine,
    },
}

impl State {
    /// 只有 `Ready` 时才有机器信息。
    pub(super) fn app(&self) -> (TailscaleApp, Option<&Machine>) {
        match self {
            State::Unreachable => (TailscaleApp::Stopped, None),
            State::Known { backend, machine } => match backend.as_str() {
                "Running" if !machine.dns_name.is_empty() => (TailscaleApp::Ready, Some(machine)),
                "NeedsLogin" | "NeedsMachineAuth" => (TailscaleApp::SignedOut, None),
                _ => (TailscaleApp::Stopped, None),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Machine {
    /// 不带结尾的点。
    pub(super) dns_name: String,
    /// 带标签的设备没有。
    pub(super) login: Option<String>,
}

impl Machine {
    pub(super) fn is(&self, saved: &Saved) -> bool {
        self.dns_name == saved.dns_name && self.login.as_deref() == Some(saved.login.as_str())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StatusJson {
    backend_state: String,
    #[serde(rename = "Self")]
    this: Option<SelfJson>,
    #[serde(default)]
    user: Option<HashMap<String, UserJson>>,
}

#[derive(Deserialize)]
struct SelfJson {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "UserID", default)]
    user_id: i64,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UserJson {
    #[serde(default)]
    login_name: String,
}

fn parse_status(text: &str) -> Option<State> {
    let status: StatusJson = serde_json::from_str(text).ok()?;
    let machine = match status.this {
        Some(this) => {
            let tagged = this.tags.is_some_and(|tags| !tags.is_empty());
            let login = status
                .user
                .unwrap_or_default()
                .remove(&this.user_id.to_string())
                .map(|user| user.login_name)
                .filter(|login| !login.is_empty() && !tagged);
            Machine {
                dns_name: this.dns_name.trim_end_matches('.').to_ascii_lowercase(),
                login,
            }
        }
        None => Machine {
            dns_name: String::new(),
            login: None,
        },
    };
    Some(State::Known {
        backend: status.backend_state,
        machine,
    })
}

/// `tailscale serve status --json`，只取用得着的。
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct ServeConfig {
    #[serde(rename = "TCP")]
    tcp: Option<HashMap<String, serde_json::Value>>,
    web: Option<HashMap<String, WebJson>>,
    allow_funnel: Option<HashMap<String, bool>>,
    /// 没带 `--bg` 跑着的那些。
    foreground: Option<HashMap<String, ServeConfig>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct WebJson {
    handlers: Option<HashMap<String, HandlerJson>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct HandlerJson {
    proxy: Option<String>,
}

impl ServeConfig {
    fn root_proxy(&self, port: u16, saved: &Saved) -> Option<&str> {
        let web = self.web.as_ref()?;
        let site = web.get(&format!("{}:{port}", saved.dns_name))?;
        site.handlers.as_ref()?.get("/")?.proxy.as_deref()
    }

    /// 已经转到这台 Gateway 现在的监听。
    pub(super) fn serves(&self, saved: &Saved) -> bool {
        self.root_proxy(saved.https_port, saved) == Some(saved.target().as_str())
    }

    /// 这个端口没人用，或者占着它的就是 Komo 上次配的那一条（密钥相同，本机端口可能变过）。
    pub(super) fn available(&self, port: u16, saved: &Saved) -> bool {
        let used = |config: &ServeConfig| {
            config
                .tcp
                .as_ref()
                .is_some_and(|tcp| tcp.contains_key(&port.to_string()))
        };
        if self.foreground.iter().flat_map(HashMap::values).any(used) {
            return false;
        }
        // 按端口找，不按主机名：电脑改过名的话，上次那一条挂在旧名字下。
        let ours = self.web.iter().flatten().any(|(site, web)| {
            site.ends_with(&format!(":{port}"))
                && web
                    .handlers
                    .as_ref()
                    .and_then(|handlers| handlers.get("/")?.proxy.as_deref())
                    .is_some_and(|proxy| proxy.ends_with(&format!("/{}", saved.secret)))
        });
        !used(self) || ours
    }

    /// 被 `tailscale funnel` 放到公网了。
    pub(super) fn public(&self, saved: &Saved) -> bool {
        self.allow_funnel
            .as_ref()
            .and_then(|funnel| funnel.get(&format!("{}:{}", saved.dns_name, saved.https_port)))
            .copied()
            .unwrap_or(false)
    }
}

impl Cli {
    pub(super) fn new(only: Option<PathBuf>) -> Self {
        Cli {
            places: match only {
                Some(path) => vec![path],
                None => PLACES.iter().map(PathBuf::from).collect(),
            },
        }
    }

    /// 找一个问得到状态的 `tailscale`（装了两份时，可能只有一份连得上正在运行的应用）。
    pub(super) async fn find(&self) -> Option<(PathBuf, State)> {
        let mut unreachable = None;
        for place in &self.places {
            match run(place, &["status", "--json", "--peers=false"]).await {
                Ok(text) => {
                    if let Some(state) = parse_status(&text) {
                        return Some((place.clone(), state));
                    }
                    unreachable = unreachable.or(Some(place));
                }
                Err(Failed::NotFound) => {}
                Err(Failed::Said(_)) => unreachable = unreachable.or(Some(place)),
            }
        }
        unreachable.map(|place| (place.clone(), State::Unreachable))
    }

    pub(super) async fn serve_config(&self, bin: &Path) -> Result<ServeConfig, String> {
        let text = run(bin, &["serve", "status", "--json"]).await?;
        serde_json::from_str(&text).map_err(|error| format!("看不懂 Tailscale 的转发配置：{error}"))
    }

    /// 配上 `https://<这台电脑>[:端口]` → `saved.target()`；`--bg` 的配置重启后还在。
    pub(super) async fn serve(&self, bin: &Path, saved: &Saved) -> Result<Applied, String> {
        let port = format!("--https={}", saved.https_port);
        let target = saved.target();
        let mut child = command(bin, &["serve", "--bg", "--yes", &port, &target])
            .spawn()
            .map_err(|error| format!("运行 tailscale 失败：{error}"))?;
        let (sender, mut lines) = mpsc::channel(64);
        if let Some(out) = child.stdout.take() {
            forward(out, sender.clone());
        }
        if let Some(err) = child.stderr.take() {
            forward(err, sender);
        }
        let mut said = Vec::new();
        let finished = tokio::time::timeout(SERVE_TIMEOUT, async {
            while let Some(line) = lines.recv().await {
                if let Some(url) = consent_url(&line, &saved.dns_name) {
                    return Ok(Applied::Consent(url));
                }
                said.push(line);
            }
            match child.wait().await {
                Ok(status) if status.success() => Ok(Applied::Done),
                _ => Err(()),
            }
        })
        .await;
        // 还挂着的（等同意、超时）由 `kill_on_drop` 收掉。
        match finished {
            Ok(Ok(applied)) => Ok(applied),
            _ => Err(refused(&said.join("\n").replace(&saved.secret, "…"))),
        }
    }

    /// 只去掉根路径那一条：同一端口上别人挂的别的路径不动。
    pub(super) async fn unserve(&self, bin: &Path, port: u16) -> Result<(), String> {
        let port = format!("--https={port}");
        run(bin, &["serve", "--yes", &port, "--set-path=/", "off"]).await?;
        Ok(())
    }
}

/// 单独占一行、又不是这台电脑自己地址的 https 链接，就是「去这里开启」的页面。
fn consent_url(line: &str, dns_name: &str) -> Option<String> {
    let url = reqwest::Url::parse(line.trim()).ok()?;
    (url.scheme() == "https" && url.host_str().is_some_and(|host| host != dns_name))
        .then(|| url.to_string())
}

fn refused(said: &str) -> String {
    let said = said.trim();
    if said.is_empty() {
        "Tailscale 没有回应，请确认它在运行后再试".to_string()
    } else {
        format!("Tailscale 没有接受：{said}")
    }
}

enum Failed {
    NotFound,
    Said(String),
}

impl From<Failed> for String {
    fn from(failed: Failed) -> String {
        match failed {
            Failed::NotFound => "这台电脑上没有找到 Tailscale".into(),
            Failed::Said(said) => refused(&said),
        }
    }
}

fn command(bin: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(bin);
    command
        .args(args)
        // macOS 应用包里的可执行文件靠它按命令行运行，不然会去开图形界面。
        .env("TAILSCALE_BE_CLI", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run(bin: &Path, args: &[&str]) -> Result<String, Failed> {
    let output = tokio::time::timeout(READ_TIMEOUT, command(bin, args).output())
        .await
        .map_err(|_| Failed::Said(String::new()))?
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Failed::NotFound,
            _ => Failed::Said(error.to_string()),
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        Err(Failed::Said(said))
    }
}

fn forward(source: impl AsyncRead + Unpin + Send + 'static, lines: mpsc::Sender<String>) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(source).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if lines.send(line).await.is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> Saved {
        Saved {
            enabled: true,
            login: "me@example.com".into(),
            dns_name: "mac.tail.ts.net".into(),
            https_port: 443,
            local_port: 5000,
            secret: "s3cret".into(),
        }
    }

    fn config(text: &str) -> ServeConfig {
        serde_json::from_str(text).expect("读得懂")
    }

    #[test]
    fn the_account_comes_from_the_user_table_and_tagged_devices_have_none() {
        let status = |tags: &str| {
            format!(
                r#"{{"BackendState":"Running","Self":{{"DNSName":"Mac.tail.ts.net.","UserID":7{tags}}},
                    "User":{{"7":{{"ID":7,"LoginName":"me@example.com"}},"8":{{"LoginName":"you@example.com"}}}}}}"#
            )
        };
        let machine = |text: &str| parse_status(text).unwrap().app().1.cloned().unwrap();
        let mine = machine(&status(""));
        assert_eq!(mine.dns_name, "mac.tail.ts.net");
        assert_eq!(mine.login.as_deref(), Some("me@example.com"));
        assert!(mine.is(&saved()));
        assert_eq!(machine(&status(r#","Tags":["tag:server"]"#)).login, None);
    }

    #[test]
    fn the_app_state_follows_the_backend_state() {
        let app = |backend: &str| {
            let text = format!(
                r#"{{"BackendState":"{backend}","Self":{{"DNSName":"mac.tail.ts.net.","UserID":1}},"User":null}}"#
            );
            parse_status(&text).unwrap().app().0
        };
        assert_eq!(app("Running"), TailscaleApp::Ready);
        assert_eq!(app("Stopped"), TailscaleApp::Stopped);
        assert_eq!(app("Starting"), TailscaleApp::Stopped);
        assert_eq!(app("NeedsLogin"), TailscaleApp::SignedOut);
        assert!(parse_status("not json").is_none());
    }

    /// 别人占着的端口不抢，自己上次留下的认得出来（改过本机端口、改过电脑名都算）。
    #[test]
    fn a_port_is_available_when_free_or_already_ours() {
        assert!(config("{}").available(443, &saved()));
        let site = |host: &str, proxy: &str| {
            config(&format!(
                r#"{{"TCP":{{"443":{{"HTTPS":true}}}},"Web":{{"{host}:443":{{"Handlers":{{"/":{{"Proxy":"{proxy}"}}}}}}}}}}"#
            ))
        };
        let ours = site("mac.tail.ts.net", "http://127.0.0.1:5000/s3cret");
        assert!(ours.serves(&saved()) && ours.available(443, &saved()));
        let moved = site("mac.tail.ts.net", "http://127.0.0.1:6000/s3cret");
        assert!(!moved.serves(&saved()) && moved.available(443, &saved()));
        assert!(site("old.tail.ts.net", "http://127.0.0.1:5000/s3cret").available(443, &saved()));
        let other = site("mac.tail.ts.net", "http://127.0.0.1:3000");
        assert!(!other.available(443, &saved()) && other.available(8443, &saved()));
        let foreground = config(r#"{"Foreground":{"x":{"TCP":{"443":{"HTTPS":true}}}}}"#);
        assert!(!foreground.available(443, &saved()));
    }

    #[test]
    fn funnel_on_our_address_counts_as_public() {
        let funnel = config(r#"{"AllowFunnel":{"mac.tail.ts.net:443":true}}"#);
        assert!(funnel.public(&saved()));
        assert!(!config(r#"{"AllowFunnel":{"mac.tail.ts.net:8443":true}}"#).public(&saved()));
    }

    #[test]
    fn only_a_foreign_https_link_on_its_own_line_is_a_consent_page() {
        let consent = |line: &str| consent_url(line, "mac.tail.ts.net");
        assert_eq!(
            consent("         https://login.tailscale.com/f/serve?node=n1").as_deref(),
            Some("https://login.tailscale.com/f/serve?node=n1")
        );
        for line in [
            "https://mac.tail.ts.net/",
            "|-- proxy http://127.0.0.1:5000/s3cret",
            "http://login.tailscale.com/f/serve",
            "To enable, visit:",
            "",
        ] {
            assert_eq!(consent(line), None, "{line}");
        }
    }
}

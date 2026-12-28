//! 沙箱的出网：沙箱里没有网卡，`komo __task-net` 在里面开一个本机端口，把连接原样转给挂进来的 unix socket；
//! 另一头是 Gateway 里的 [`serve`]，只认 `CONNECT 主机:443`，主机要在名单里。
//!
//! TLS 是任务和网站之间的，这里只看得到主机名。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

/// 默认放行：代码托管与各语言装依赖的地方。`*.` 开头的连它的子域名一起放。
pub const DEFAULT_HOSTS: &[&str] = &[
    "github.com",
    "codeload.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "gitlab.com",
    "crates.io",
    "*.crates.io",
    "static.rust-lang.org",
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "nodejs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "sum.golang.org",
    "go.dev",
    "dl.google.com",
    "repo1.maven.org",
    "repo.maven.apache.org",
    "services.gradle.org",
    "plugins.gradle.org",
    "rubygems.org",
];

const HEAD_LIMIT: usize = 8 * 1024;
const HEAD_WAIT: Duration = Duration::from_secs(10);
const CONNECT_WAIT: Duration = Duration::from_secs(20);

pub type Hosts = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// `host` 在不在名单里。
pub fn allowed(host: &str, extra: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    DEFAULT_HOSTS
        .iter()
        .copied()
        .chain(extra.iter().map(String::as_str))
        .any(|rule| match rule.strip_prefix("*.") {
            Some(domain) => host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.')),
            None => host == rule,
        })
}

/// 在 `sock` 上开代理，一直跑到任务被取消。上一次进程留下的 socket 文件先删掉。
pub async fn serve(sock: PathBuf, extra: Hosts) -> std::io::Result<()> {
    if let Some(dir) = sock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    loop {
        let (client, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "任务代理接不了连接");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let extra = Arc::clone(&extra);
        tokio::spawn(async move {
            if let Err(error) = relay(client, &extra(), 443).await {
                tracing::debug!(%error, "任务的一条连接断了");
            }
        });
    }
}

async fn relay(mut client: UnixStream, extra: &[String], port: u16) -> std::io::Result<()> {
    let head = match tokio::time::timeout(HEAD_WAIT, read_head(&mut client)).await {
        Ok(head) => head?,
        Err(_) => return Ok(()),
    };
    let host = match target(&head) {
        Some(host) if allowed(&host, extra) => host,
        Some(host) => {
            tracing::info!(%host, "任务想连的网站不在名单里，已拒绝");
            return refuse(&mut client, &format!(
                "{host} is not allowed in the task sandbox; add it to [execution] task_hosts in Komo config\n"
            ))
            .await;
        }
        None => {
            return refuse(&mut client, "only HTTPS (CONNECT host:443) is allowed\n").await;
        }
    };
    let upstream = TcpStream::connect((host.as_str(), port));
    let mut upstream = match tokio::time::timeout(CONNECT_WAIT, upstream).await {
        Ok(Ok(upstream)) => upstream,
        _ => {
            let answer = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
            return client.write_all(answer.as_bytes()).await;
        }
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn refuse(client: &mut UnixStream, why: &str) -> std::io::Result<()> {
    let answer = format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{why}",
        why.len()
    );
    client.write_all(answer.as_bytes()).await?;
    client.shutdown().await
}

/// 逐字节读到空行：后面的字节属于 TLS，不能多读。
async fn read_head(client: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < HEAD_LIMIT {
        head.push(client.read_u8().await?);
    }
    Ok(head)
}

/// `CONNECT 主机:443 HTTP/1.1` 里的主机；别的写法一律不认。
fn target(head: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(head).ok()?.lines().next()?;
    let mut words = line.split(' ');
    let (method, address) = (words.next()?, words.next()?);
    let host = address.strip_suffix(":443")?;
    let plain = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    (method == "CONNECT" && plain).then(|| host.to_owned())
}

/// `komo __task-net <socket> <端口> -- <命令…>`：在沙箱里开转发，跑命令，以它的退出码退出。
pub async fn run(sock: &Path, port: u16, command: &[String]) -> i32 {
    let fail = |what: &str, error: std::io::Error| {
        let _ = writeln!(std::io::stderr(), "{what}：{error}");
        126
    };
    match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => {
            tokio::spawn(forward(listener, sock.to_owned()));
        }
        Err(error) => return fail("沙箱的联网转发起不来", error),
    }
    let Some((program, args)) = command.split_first() else {
        return 2;
    };
    match tokio::process::Command::new(program)
        .args(args)
        .status()
        .await
    {
        Ok(status) => exit_code(status),
        Err(error) => fail(program, error),
    }
}

async fn forward(listener: TcpListener, sock: PathBuf) {
    while let Ok((mut client, _)) = listener.accept().await {
        let sock = sock.clone();
        tokio::spawn(async move {
            if let Ok(mut gateway) = UnixStream::connect(&sock).await {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut gateway).await;
            }
        });
    }
}

/// 被信号杀掉的按 shell 的惯例记成 128 + 信号。
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt as _;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(host: &str, port: u16, then: &str) -> String {
        let (mut task, gateway) = UnixStream::pair().unwrap();
        let extra = vec!["localhost".to_owned()];
        let relaying = tokio::spawn(async move { relay(gateway, &extra, port).await });
        let head = format!("CONNECT {host}:443 HTTP/1.1\r\n\r\n{then}");
        task.write_all(head.as_bytes()).await.unwrap();
        task.shutdown().await.unwrap();
        let mut answer = String::new();
        let _ = task.read_to_string(&mut answer).await;
        let _ = relaying.await.unwrap();
        answer
    }

    /// 名单里的原样接通，别的收到 403 并知道去改哪个配置。
    #[tokio::test]
    async fn a_listed_host_is_connected_and_others_are_told_why_not() {
        let listener = TcpListener::bind("localhost:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut site, _) = listener.accept().await.unwrap();
            let mut got = String::new();
            site.read_to_string(&mut got).await.unwrap();
            site.write_all(format!("got {got}").as_bytes())
                .await
                .unwrap();
        });
        let answer = ask("localhost", port, "ping").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.ends_with("got ping"), "{answer}");

        let answer = ask("evil.example", port, "").await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
        assert!(answer.contains("task_hosts"), "{answer}");
    }

    #[test]
    fn only_listed_hosts_over_https_are_allowed() {
        let extra = vec!["git.example.com".to_owned()];
        for host in [
            "github.com",
            "GitHub.com.",
            "index.crates.io",
            "git.example.com",
        ] {
            assert!(allowed(host, &extra), "{host}");
        }
        for host in [
            "evil.com",
            "notgithub.com",
            "github.com.evil.com",
            "evilcrates.io",
        ] {
            assert!(!allowed(host, &extra), "{host}");
        }
        assert_eq!(
            target(b"CONNECT github.com:443 HTTP/1.1\r\n\r\n").as_deref(),
            Some("github.com")
        );
        for bad in [
            "GET http://github.com/ HTTP/1.1\r\n\r\n",
            "CONNECT 127.0.0.1:7777 HTTP/1.1\r\n\r\n",
            "CONNECT [::1]:443 HTTP/1.1\r\n\r\n",
            "CONNECT :443 HTTP/1.1\r\n\r\n",
        ] {
            assert_eq!(target(bad.as_bytes()), None, "{bad}");
        }
    }
}

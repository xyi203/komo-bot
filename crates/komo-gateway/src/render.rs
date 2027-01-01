//! 服务端画首屏（`docs/web.md` §4）：拉起 Bun 跑网页目录里的 `.server/render.js`，把首屏数据交给它，拿回画好的 HTML。
//!
//! 一行一个请求、一行一个结果，走标准输入输出；它不监听端口，也拿不到登录凭据。没装 Bun、网页没带 `.server/`、
//! 画得太慢或出错，都回 `None`，调用方照常给静态的壳。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot};

/// 画一页最多等这么久，再久不如直接给壳。
const PATIENCE: Duration = Duration::from_millis(400);
/// 没起来或退了，隔这么久才再拉一次。
const RESTART: Duration = Duration::from_secs(30);
/// 只把用得上的环境变量交给它，模型密钥之类留在 Gateway。
const ENV: [&str; 5] = ["PATH", "HOME", "TMPDIR", "LANG", "TZ"];

type Ask = (Value, oneshot::Sender<String>);

#[derive(Debug, Default)]
pub struct Renderer {
    web_dir: Option<PathBuf>,
    bun: Option<PathBuf>,
    next: AtomicU64,
    live: Mutex<Option<Live>>,
}

#[derive(Debug)]
struct Live {
    /// 网页目录的真实路径：装了新网页（换符号链接）就对不上，得换一个进程。
    generation: PathBuf,
    started: Instant,
    asks: mpsc::Sender<Ask>,
}

#[derive(Deserialize)]
struct Answer {
    id: u64,
    html: Option<String>,
    error: Option<String>,
}

impl Renderer {
    pub fn new(web_dir: Option<PathBuf>) -> Self {
        // 和 `komo` 装在一起的优先，没有就用 PATH 里的
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("bun")))
            .filter(|bun| bun.is_file());
        Renderer {
            web_dir,
            bun: Some(beside.unwrap_or_else(|| "bun".into())),
            ..Default::default()
        }
    }

    /// 画一页。`page` 是 `render.js` 的 `render` 要的那几样。
    pub async fn render(&self, mut page: Value) -> Option<String> {
        let asks = self.ready().await?;
        page["id"] = self.next.fetch_add(1, Ordering::Relaxed).into();
        let (reply, html) = oneshot::channel();
        asks.try_send((page, reply)).ok()?;
        tokio::time::timeout(PATIENCE, html).await.ok()?.ok()
    }

    /// 现在这一代网页的进程；没有就拉起来（启动时先调一次，第一次打开就不用等它）。
    pub async fn ready(&self) -> Option<mpsc::Sender<Ask>> {
        let generation = tokio::fs::canonicalize(self.web_dir.as_ref()?).await.ok()?;
        let mut live = self.live.lock().await;
        if let Some(live) = live.as_ref()
            && live.generation == generation
            && (!live.asks.is_closed() || live.started.elapsed() < RESTART)
        {
            return (!live.asks.is_closed()).then(|| live.asks.clone());
        }
        let script = generation.join(".server/render.js");
        if !tokio::fs::try_exists(&script).await.unwrap_or(false) {
            return None;
        }
        let (asks, inbox) = mpsc::channel(8);
        *live = Some(Live {
            generation,
            started: Instant::now(),
            asks: asks.clone(),
        });
        let bun = self.bun.clone()?;
        tokio::spawn(async move {
            match run(&bun, &script, inbox).await {
                Ok(()) => tracing::info!("画首屏的进程退了"),
                Err(error) => {
                    tracing::info!(%error, bun = %bun.display(), "不在服务端画首屏，直接给静态网页")
                }
            }
        });
        Some(asks)
    }
}

/// 跑到它退出，或者没人再要它画（换了新的一代）为止。
async fn run(bun: &Path, script: &Path, mut inbox: mpsc::Receiver<Ask>) -> std::io::Result<()> {
    let mut child = Command::new(bun)
        .arg(script)
        .env_clear()
        .envs(
            ENV.iter()
                .filter_map(|name| Some((name, std::env::var_os(name)?))),
        )
        .env("NODE_ENV", "production")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut errors = BufReader::new(child.stderr.take().expect("接了标准错误")).lines();
    tokio::spawn(async move {
        while let Ok(Some(line)) = errors.next_line().await {
            tracing::warn!(target: "komo_render", "{line}");
        }
    });
    let mut lines = BufReader::new(child.stdout.take().expect("接了标准输出")).lines();
    let mut stdin = child.stdin.take().expect("接了标准输入");
    let waiting: Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<String>>>> = Arc::default();
    // 读写分开：一页的数据比管道大时，两头互相等着就卡死了
    let sent = Arc::clone(&waiting);
    let write = async move {
        while let Some((page, reply)) = inbox.recv().await {
            let id = page["id"].as_u64().unwrap_or_default();
            sent.lock().unwrap().insert(id, reply);
            stdin.write_all(format!("{page}\n").as_bytes()).await?;
        }
        Ok(())
    };
    let read = async {
        while let Some(line) = lines.next_line().await? {
            let Ok(answer) = serde_json::from_str::<Answer>(&line) else {
                continue;
            };
            let reply = waiting.lock().unwrap().remove(&answer.id);
            match (answer.html, reply) {
                (Some(html), Some(reply)) => drop(reply.send(html)),
                (None, _) => tracing::warn!(error = answer.error, "首屏没画出来"),
                _ => {}
            }
        }
        Ok(())
    };
    tokio::select! {
        done = write => done,
        done = read => done,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    /// 用 sh 顶替 Bun：验的是 Gateway 这一侧。
    fn renderer(dir: &Path, script: &str) -> Renderer {
        std::fs::create_dir_all(dir.join(".server")).unwrap();
        std::fs::write(dir.join(".server/render.js"), script).unwrap();
        Renderer {
            web_dir: Some(dir.into()),
            bun: Some("sh".into()),
            ..Default::default()
        }
    }

    const ECHO: &str = r#"while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  printf '{"id":%s,"html":"page %s"}\n' "$id" "$id"
done"#;

    #[tokio::test]
    async fn each_page_gets_its_own_answer() {
        let dir = tempfile::tempdir().unwrap();
        let renderer = renderer(dir.path(), ECHO);
        for id in 0..3 {
            let html = renderer.render(json!({ "path": "/" })).await;
            assert_eq!(html, Some(format!("page {id}")));
        }
    }

    #[tokio::test]
    async fn a_slow_broken_or_missing_renderer_means_no_page() {
        let dir = tempfile::tempdir().unwrap();
        let none = Renderer::new(Some(dir.path().into()));
        assert_eq!(none.render(json!({})).await, None);

        assert_eq!(
            renderer(dir.path(), "sleep 5").render(json!({})).await,
            None
        );
        assert_eq!(renderer(dir.path(), "exit 1").render(json!({})).await, None);

        let mut no_bun = renderer(dir.path(), ECHO);
        no_bun.bun = Some("/nonexistent/bun".into());
        assert_eq!(no_bun.render(json!({})).await, None);
    }

    #[tokio::test]
    async fn a_new_web_gets_a_new_process() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old"), dir.path().join("new"));
        drop(renderer(&old, ECHO));
        drop(renderer(&new, &ECHO.replace("page", "new page")));
        let web = dir.path().join("web");
        std::os::unix::fs::symlink(&old, &web).unwrap();
        let renderer = Renderer {
            web_dir: Some(web.clone()),
            bun: Some("sh".into()),
            ..Default::default()
        };
        assert_eq!(renderer.render(json!({})).await.unwrap(), "page 0");
        std::fs::remove_file(&web).unwrap();
        std::os::unix::fs::symlink(&new, &web).unwrap();
        assert_eq!(renderer.render(json!({})).await.unwrap(), "new page 1");
    }
}

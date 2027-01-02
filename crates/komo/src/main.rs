//! komo 二进制（`docs/komo_bot.md` §3）：起停 Gateway。对话与设置在网页和渠道里，Bot 的能力是工具。

mod telemetry;

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use komo_gateway::discovery::{self, Discovered};
use komo_gateway::service::units;

/// 等 Gateway 就绪最多等多久。
const READY_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(name = "komo", version, about = "komo：个人 Agent 框架", long_about = None, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// codemode 的脚本 worker：Gateway 为每次 codemode 调用起一个，stdio 上说行 JSON
    /// （`docs/codemode.md` §3）。不给人用，不进 `--help`。
    #[command(name = "__codemode-worker", hide = true)]
    CodemodeWorker,
    /// 写代码的任务的沙箱里，把本机端口转给 Gateway 的代理再跑命令（`docs/sandbox.md`）。不给人用。
    #[command(name = "__task-net", hide = true)]
    TaskNet {
        sock: PathBuf,
        port: u16,
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// 起停 Gateway；不带子命令等于 `start`。
    #[command(args_conflicts_with_subcommands = true)]
    Gateway {
        /// 在前台运行（systemd / launchd 单元与容器用）。
        #[arg(long)]
        foreground: bool,
        #[command(subcommand)]
        action: Option<GatewayCommand>,
    },
}

#[derive(Subcommand)]
enum GatewayCommand {
    /// 后台启动并等它就绪，打印一条打开就已登录的一次性网页链接；已经在跑就只打印链接。
    Start,
    /// 停止后台进程。
    Stop {
        /// 先等这个进程退出再动手（Gateway 自己的 shell 里跑 stop 时由它起的后台进程用）。
        #[arg(long, hide = true)]
        after_pid: Option<u32>,
    },
    /// 重启后台进程。
    Restart {
        /// 同 `stop --after-pid`。
        #[arg(long, hide = true)]
        after_pid: Option<u32>,
    },
    /// 看它在不在跑；不会启动它。
    Status,
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    // §13.4 reqwest 行：reqwest 用 `rustls-no-provider`，进程里必须由我们自己装上
    // ring provider。这一步必须发生在任何网络线程之前，
    // 否则第一次握手会因为没有默认 provider 而 panic。
    // rustls 0.23.48 起因 ring 没有后量子算法把它标为弃用；换 aws-lc-rs 要带进 C 工具链，继续用 ring。
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("安装 rustls ring provider");

    let result = match Cli::parse().command {
        Command::CodemodeWorker => std::process::exit(komo_tools::codemode::worker::run()),
        Command::TaskNet {
            sock,
            port,
            command,
        } => std::process::exit(komo_tools::jail::net::run(&sock, port, &command).await),
        Command::Gateway { foreground, action } => gateway(foreground, action).await,
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn gateway(
    foreground: bool,
    action: Option<GatewayCommand>,
) -> Result<(), Box<dyn std::error::Error>> {
    let home = komo_gateway::config::resolve_home(None)?;
    if foreground {
        return run_foreground(&home).await;
    }
    init_tracing(None, None);
    let user_home = komo_gateway::config::user_home()?;
    match action.unwrap_or(GatewayCommand::Start) {
        GatewayCommand::Start => {
            let found = start(&user_home, &home).await?;
            println!("Gateway 在跑：{}", found.base_url());
            match found.login_link().await {
                Ok(link) => println!("打开网页（一次性链接，两分钟内有效）：{link}"),
                Err(error) => tracing::warn!(%error, "没换到登录链接"),
            }
        }
        GatewayCommand::Stop { after_pid } => {
            if let Some(by) = deferred(after_pid, &user_home, &home, units::Deferred::Stop)? {
                println!(
                    "这条命令跑在 Gateway 自己里面：等它结束、结果记进会话之后再停（{by}）。\
                     停下之后要在终端里跑 `komo gateway start` 才会再起来"
                );
                return Ok(());
            }
            units::stop(&user_home, &home)?;
            println!("已请服务管理器停止 Gateway");
        }
        GatewayCommand::Restart { after_pid } => {
            if let Some(by) = deferred(after_pid, &user_home, &home, units::Deferred::Restart)? {
                println!(
                    "这条命令跑在 Gateway 自己里面：等它结束、结果记进会话之后再重启（{by}）。\
                     重启时事件订阅会断开几秒，之后自己重连"
                );
                return Ok(());
            }
            units::restart(&user_home, &home)?;
            println!("Gateway 已重启：{}", ready(&home).await?.base_url());
        }
        GatewayCommand::Status => status(&user_home, &home).await,
    }
    Ok(())
}

async fn start(user_home: &Path, home: &Path) -> Result<Discovered, Box<dyn std::error::Error>> {
    match discovery::discover(home).await {
        Ok(found) => return Ok(found),
        Err(error) if !error.is_not_running() => return Err(error.into()),
        Err(_) => {}
    }
    units::ensure_owns(user_home, home)?;
    init_if_fresh(home)?;
    units::start(user_home, home)?;
    ready(home).await
}

/// 全新的机器先生成一份能起来的配置，密钥到网页里填。
fn init_if_fresh(home: &Path) -> Result<(), komo_gateway::config::InitError> {
    if komo_gateway::config::init_if_fresh(home)?.is_some() {
        eprintln!("第一次用，已在 {} 生成配置。", home.display());
    }
    Ok(())
}

async fn ready(home: &Path) -> Result<Discovered, Box<dyn std::error::Error>> {
    discovery::wait_ready(home, READY_TIMEOUT)
        .await
        .map_err(|error| {
            format!(
                "{error}\n看一眼日志：{}（最新的那个）",
                home.join("logs/gateway.log.*").display()
            )
            .into()
        })
}

async fn status(user_home: &Path, home: &Path) {
    let found = match discovery::discover(home).await {
        Ok(found) => found,
        Err(error) => return println!("没在跑：{error}"),
    };
    println!(
        "在跑：{}（{}，启动于 {}）",
        found.base_url(),
        found.health.version,
        found.health.started_at
    );
    let managed = units::status().unwrap_or_else(|error| format!("（{error}）"));
    // 单元名是全局的：它服务的数据目录与这条命令看的可以不是同一个。
    let unit = match units::installed_home(user_home) {
        Some(installed) if units::same_home(&installed, home) => {
            format!("（单元服务 {}）", installed.display())
        }
        Some(installed) => format!("（单元服务 {}，不是这个数据目录）", installed.display()),
        None => "（还没装单元）".into(),
    };
    println!("服务管理器：{}{unit}", managed.trim());
}

/// 在 Gateway 自己的 shell 里停或重启它：交给这条命令之外的人，等它结束后再做（`units::defer`）。
/// 返回交给了谁；`None` = 现在就可以动手。
fn deferred(
    after_pid: Option<u32>,
    user_home: &Path,
    home: &Path,
    what: units::Deferred,
) -> Result<Option<String>, units::UnitError> {
    if let Some(pid) = after_pid {
        units::wait_for_exit(pid, Duration::from_secs(30));
        // 再留一点时间让 Gateway 把那次调用的结果落盘、把那条 Run 收尾。
        std::thread::sleep(Duration::from_millis(1500));
        return Ok(None);
    }
    if units::inside_gateway() {
        return units::defer(user_home, home, what).map(Some);
    }
    Ok(None)
}

async fn run_foreground(home: &Path) -> Result<(), Box<dyn std::error::Error>> {
    init_if_fresh(home)?;
    // OTLP 端点是启动期键：在装 tracing 之前读，exporter 随 subscriber 一起建好。
    // 读不出配置不在这里报——`run` 自己会带着原因失败。
    let endpoint =
        komo_gateway::config::load_or_last_good(&komo_gateway::config::LoadOptions::at(home))
            .ok()
            .and_then(|loaded| loaded.snapshot.start_only.otlp_endpoint.clone());
    let status = std::sync::Arc::new(komo_gateway::TelemetryStatus::new(endpoint.clone()));
    let telemetry = endpoint.as_deref().map(|endpoint| {
        telemetry::Telemetry::build(endpoint, &host_name(), std::sync::Arc::clone(&status))
    });
    let (telemetry, build_error) = match telemetry {
        Some(Ok(telemetry)) => (Some(telemetry), None),
        Some(Err(error)) => (None, Some(error)),
        None => (None, None),
    };
    init_tracing(Some(home), telemetry.as_ref());
    if let Some(error) = build_error {
        tracing::warn!(%error, "遥测导出没建起来，本次运行不上报");
    }
    let outcome = komo_gateway::run(komo_gateway::ServiceOptions {
        home: Some(home.to_path_buf()),
        listen: None,
        llm: None,
        stream: None,
        memory_backend: None,
        // 生产上用当前用户的家目录：`~/.agents/skills` 是与其他本地 agent 共享的
        // 那一份（§5.6）。
        shared_home: None,
        telemetry: telemetry.as_ref().map(|_| status),
        direct_bin: None,
    })
    .await;
    if let Some(telemetry) = telemetry {
        // SDK 的线程要 join、blocking reqwest 不能在 async 上下文里 drop。
        let _ = tokio::task::spawn_blocking(move || telemetry.shutdown()).await;
    }
    Ok(outcome?)
}

/// 实例标识：本机主机名（Mac 与 NAS 两个实例分得开）。取不到就是 `unknown`。
fn host_name() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// 日志：级别看 `KOMO_LOG`。Gateway 只写一份 `logs/gateway.log.<日期>`（按天轮转，留 7 个）；
/// stderr 层在 Gateway 里只有 stderr 是终端时才开——服务管理器会把 stderr 收进它自己的
/// 文件，再开就是同一行写两份。文件开不出来时退回 stderr，不至于一行日志都没有。
/// 文本日志（文件、stderr）的过滤：级别看 `KOMO_LOG`，并且**永远不含** `komo::metrics`
/// 指标事件——它们只给 MetricsLayer（`telemetry::export_filter`）。
fn log_filter() -> tracing_subscriber::EnvFilter {
    let filter = tracing_subscriber::EnvFilter::try_from_env("KOMO_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    exclude_metrics(filter)
}

fn exclude_metrics(filter: tracing_subscriber::EnvFilter) -> tracing_subscriber::EnvFilter {
    filter.add_directive("komo::metrics=off".parse().expect("静态指令"))
}

fn init_tracing(gateway_home: Option<&Path>, telemetry: Option<&telemetry::Telemetry>) {
    use std::io::IsTerminal;
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let file = gateway_home.and_then(|home| {
        let appender = tracing_appender::rolling::RollingFileAppender::builder()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("gateway.log")
            .max_log_files(7)
            .build(home.join("logs"))
            .ok()?;
        Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(appender)
                .with_filter(log_filter()),
        )
    });
    let stderr = (gateway_home.is_none() || file.is_none() || std::io::stderr().is_terminal())
        .then(|| {
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(log_filter())
        });
    let otel = telemetry.map(|telemetry| {
        telemetry
            .trace_layer()
            .with_filter(telemetry::export_filter())
    });
    let metrics = telemetry.map(|telemetry| {
        telemetry
            .metrics_layer()
            .with_filter(telemetry::export_filter())
    });

    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .with(otel)
        .with(metrics)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// 指标事件（`komo::metrics`，DEBUG）不进文本日志：哪怕 `KOMO_LOG=debug`。
    #[test]
    fn metrics_events_stay_out_of_the_text_log() {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::Layer as _;
        use tracing_subscriber::layer::SubscriberExt;

        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buf = Buf::default();
        let sink = buf.clone();
        let layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .with_filter(exclude_metrics(tracing_subscriber::EnvFilter::new("debug")));
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            tracing::event!(target: "komo::metrics", tracing::Level::DEBUG, histogram.x_seconds = 0.5_f64, "m");
            tracing::debug!("plain-debug-line");
        });
        let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(text.contains("plain-debug-line"), "{text}");
        assert!(
            !text.contains("komo::metrics") && !text.contains("x_seconds"),
            "{text}"
        );
    }

    /// clap 的命令树自洽（重名、短选项冲突、必填与默认值打架都在这里挂）。
    #[test]
    fn the_command_tree_is_well_formed() {
        Cli::command().debug_assert();
    }

    /// `stop` / `restart` 的 `--after-pid` 只给 Gateway 自己的 shell 里起的后台进程用：
    /// 不带它就是平常那一条。
    #[test]
    fn restart_and_stop_take_a_hidden_after_pid() {
        let Command::Gateway {
            action: Some(GatewayCommand::Restart { after_pid }),
            ..
        } = Cli::parse_from(["komo", "gateway", "restart"]).command
        else {
            panic!("解析不出 restart");
        };
        assert_eq!(after_pid, None);
        let Command::Gateway {
            action: Some(GatewayCommand::Stop { after_pid }),
            ..
        } = Cli::parse_from(["komo", "gateway", "stop", "--after-pid", "42"]).command
        else {
            panic!("解析不出 stop --after-pid");
        };
        assert_eq!(after_pid, Some(42));
    }
}

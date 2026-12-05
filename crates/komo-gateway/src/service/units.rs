//! 后台进程：Fedora 用 systemd --user，Mac 用 launchd（§3）。
//!
//! 「服务管理器运行**前台形式**的 Gateway」——单元里写的永远是
//! `komo gateway --foreground`；`komo gateway` 自己只负责把单元装上并请服务管理器起它，
//! 然后等就绪。
//!
//! 「`status` 与 `stop` **不隐式启动服务**。」
//!
//! **单元里只有 `KOMO_HOME` 与 `PATH`，没有任何凭证。** `.env` 由 Gateway 自己读（§12），
//! 要用的时候按名解析（`ConfigHolder::secrets`）。理由有三条，每一条
//! 单独就够：launchd 没有 `EnvironmentFile` 的等价物，只能把值逐字抄进 plist；一旦抄进去，
//! `.env` 的热重载就失效了，旧值活到下一次重装单元为止；而进了进程环境的东西，这台
//! 机器上每一个子进程与每一条 `/proc/<pid>/environ` 都看得见。
//!
//! `PATH` 取自**写单元的那个进程**（操作者的 CLI），每次 start / restart 重写单元时随之
//! 刷新。不写它，Gateway 与它起的每个 `bash` 子进程就只有服务管理器的默认
//! `/usr/bin:/bin:/usr/sbin:/sbin`——2026-09-24 实测：会话里 `komo` 与 `rg` 都是
//! `command not found`。`PATH` 不是凭证，上面三条理由不适用于它。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 单元 / 作业的名字。
pub const UNIT: &str = "komo-gateway";
/// launchd 的标签。
pub const LABEL: &str = "dev.komo.gateway";

#[derive(Debug, thiserror::Error)]
pub enum UnitError {
    /// 这台机器上没有服务管理器（容器、或者没跑 systemd 的 Linux）。
    #[error("这台机器上没有可用的服务管理器：请前台运行 `komo gateway --foreground`")]
    NoManager,
    /// 这个数据目录不是默认那一个，而单元名是全局的。
    #[error(
        "{home} 不是默认数据目录（{default}），而单元名是全局的：拿它去装服务，改写的正是现役那一份。\
         要手动跑就前台来：`KOMO_HOME={home} komo gateway --foreground`"
    )]
    NotTheDefaultHome { home: PathBuf, default: PathBuf },
    #[error("写单元文件 {path} 失败：{message}")]
    Write { path: PathBuf, message: String },
    #[error("{command} 失败：{message}")]
    Command { command: String, message: String },
}

/// 默认数据目录：`~/.komo`（§3）。**只有它拥有那个全局单元名。**
pub fn default_home(home_dir: &Path) -> PathBuf {
    home_dir.join(".komo")
}

/// 两个路径是不是同一个数据目录：字面相同，或者解析到同一处（软链接、结尾多一个 `/`）。
pub fn same_home(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(given), Ok(other)) => given == other,
        _ => false,
    }
}

/// 这个数据目录是不是默认那一个。
///
/// 单元名是**全局**的（`komo-gateway.service` / `dev.komo.gateway`）：让一个非默认的
/// `KOMO_HOME` 去写它，不是"多装一个服务"，而是**把现役服务改写成指向自己**。
/// 2026-09-21 实测过一次——`KOMO_HOME=/tmp/komo-cfg-upgrade komo config check` 走
/// `connect_or_start` → `units::start`，把现役单元换成了 debug 构建 + 沙箱数据目录，
/// 现役服务随即下线。所以非默认 home 一律不碰服务管理器。
pub fn owns_unit(home_dir: &Path, komo_home: &Path) -> bool {
    same_home(komo_home, &default_home(home_dir))
}

/// 单元文件里那个 `KOMO_HOME`：**这个单元实际在服务哪个数据目录**。
///
/// `status` 要说得出这一句——"我现在连的是谁"与"现役服务在服务谁"是两件事，而单元名
/// 是全局的（见 [`owns_unit`]），两者不一致时正是出事时的样子。
pub fn installed_home(home_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(unit_path(home_dir)).ok()?;
    // systemd：`Environment=KOMO_HOME=<path>`；launchd：`<key>KOMO_HOME</key><string><path></string>`。
    if let Some(rest) = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Environment="))
        .find_map(|vars| {
            vars.split_whitespace()
                .find_map(|var| var.strip_prefix("KOMO_HOME="))
        })
    {
        return Some(PathBuf::from(rest.trim()));
    }
    let marker = "<key>KOMO_HOME</key><string>";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find("</string>")?;
    Some(PathBuf::from(rest[..end].trim()))
}

/// 非默认数据目录一律不碰服务管理器（见 [`owns_unit`]）。调用方在"要改要停"之前先问一次。
pub fn ensure_owns(home_dir: &Path, komo_home: &Path) -> Result<(), UnitError> {
    if owns_unit(home_dir, komo_home) {
        return Ok(());
    }
    Err(UnitError::NotTheDefaultHome {
        home: komo_home.to_path_buf(),
        default: default_home(home_dir),
    })
}

/// 这台机器用哪一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Launchd,
    Systemd,
    None,
}

pub fn manager() -> Manager {
    if cfg!(target_os = "macos") {
        return Manager::Launchd;
    }
    // systemd --user 要有一个用户总线才谈得上（容器里通常没有）。
    if cfg!(target_os = "linux") && which("systemctl").is_some() && user_bus_present() {
        return Manager::Systemd;
    }
    Manager::None
}

fn user_bus_present() -> bool {
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// 单元文件的位置。
pub fn unit_path(home_dir: &Path) -> PathBuf {
    match manager() {
        Manager::Launchd => home_dir.join(format!("Library/LaunchAgents/{LABEL}.plist")),
        _ => home_dir.join(format!(".config/systemd/user/{UNIT}.service")),
    }
}

/// 单元文件的正文。`path` 是写单元那个进程的 `PATH`；没有或为空就不写这一项，
/// 不替它编一个默认值。
pub fn unit_text(
    manager: Manager,
    exe: &Path,
    komo_home: &Path,
    logs: &Path,
    path: Option<&str>,
) -> String {
    let path = path.filter(|value| !value.is_empty());
    match manager {
        Manager::Launchd => format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>gateway</string>
    <string>--foreground</string>
  </array>
  <!-- 只有 KOMO_HOME 与 PATH。凭证在 {home}/.env，由 Gateway 自己读取，不进本文件。
       PATH 抄自写本文件的 CLI，bash 工具的子进程继承它；每次 start / restart 重写。 -->
  <key>EnvironmentVariables</key>
  <dict><key>KOMO_HOME</key><string>{home}</string>{path_entry}</dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>{logs}/gateway.out.log</string>
  <key>StandardErrorPath</key><string>{logs}/gateway.err.log</string>
</dict>
</plist>
"#,
            exe = exe.display(),
            home = komo_home.display(),
            logs = logs.display(),
            path_entry = path
                .map(|value| format!("<key>PATH</key><string>{}</string>", xml_escape(value)))
                .unwrap_or_default(),
        ),
        _ => format!(
            r#"[Unit]
Description=komo gateway
After=network.target

[Service]
Type=simple
# 只有 KOMO_HOME 与 PATH。凭证在 {home}/.env，由 Gateway 自己读取，不进本文件。
# PATH 抄自写本文件的 CLI，bash 工具的子进程继承它；每次 start / restart 重写。
Environment=KOMO_HOME={home}
{path_line}ExecStart={exe} gateway --foreground
Restart=on-failure
RestartSec=3
# 停机有界：`Running::stop` 自己的排空窗口是 10s，再久就是这个进程卡住了。systemd 默认
# 停等 90s，真卡住一次 `komo gateway restart` 就白等一分半，所以这里压到 20s——超过就
# 让 systemd 收尾。
TimeoutStopSec=20

[Install]
WantedBy=default.target
"#,
            exe = exe.display(),
            home = komo_home.display(),
            path_line = path
                .map(|value| format!("Environment=\"PATH={}\"\n", systemd_quote(value)))
                .unwrap_or_default(),
        ),
    }
}

/// plist 是 XML：`&` `<` `>` 要转义。
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 放进 `Environment="…"` 的双引号里：`\` 与 `"` 是转义，`%` 是说明符（要写 `%%`），
/// 换行会断开这一行。路径里的空格在引号里原样保留。
fn systemd_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

/// 把单元文件写到用户目录。
///
/// **只有默认数据目录能走到这里**（[`owns_unit`]）：非默认的 `KOMO_HOME` 去写这个全局
/// 单元名，等于把现役服务改写成指向自己。
pub fn install(home_dir: &Path, komo_home: &Path) -> Result<PathBuf, UnitError> {
    ensure_owns(home_dir, komo_home)?;
    let manager = manager();
    if manager == Manager::None {
        return Err(UnitError::NoManager);
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("komo"));
    let logs = komo_home.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let path = unit_path(home_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| UnitError::Write {
            path: path.clone(),
            message: error.to_string(),
        })?;
    }
    let search_path = std::env::var("PATH").ok();
    let text = unit_text(manager, &exe, komo_home, &logs, search_path.as_deref());
    std::fs::write(&path, text).map_err(|error| UnitError::Write {
        path: path.clone(),
        message: error.to_string(),
    })?;
    Ok(path)
}

/// 请服务管理器起它。
pub fn start(home_dir: &Path, komo_home: &Path) -> Result<(), UnitError> {
    let path = install(home_dir, komo_home)?;
    match manager() {
        Manager::Launchd => {
            // `bootstrap` 之后再 `kickstart`：已经装过的那一次 bootstrap 会失败，忽略。
            let domain = format!("gui/{}", uid());
            let _ = run(
                "launchctl",
                &["bootstrap", &domain, &path.display().to_string()],
            );
            run("launchctl", &["kickstart", &format!("{domain}/{LABEL}")])
        }
        Manager::Systemd => {
            run("systemctl", &["--user", "daemon-reload"])?;
            run("systemctl", &["--user", "enable", "--now", UNIT])
        }
        Manager::None => Err(UnitError::NoManager),
    }
}

/// 停。**不隐式启动服务。** 同样只有默认数据目录能停（停的是那个全局单元）。
pub fn stop(home_dir: &Path, komo_home: &Path) -> Result<(), UnitError> {
    ensure_owns(home_dir, komo_home)?;
    match manager() {
        Manager::Launchd => run("launchctl", &["bootout", &format!("gui/{}/{LABEL}", uid())]),
        Manager::Systemd => run("systemctl", &["--user", "stop", UNIT]),
        Manager::None => Err(UnitError::NoManager),
    }
}

/// 重启。
pub fn restart(home_dir: &Path, komo_home: &Path) -> Result<(), UnitError> {
    let _ = stop(home_dir, komo_home);
    // launchd 的 bootout 是异步的：服务还在卸的那几百毫秒里 bootstrap 会失败（被
    // `start` 吞掉），随后 kickstart 就找不到服务。等它真的消失再起。
    for _ in 0..25 {
        if status().is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    start(home_dir, komo_home)
}

/// 这条命令是不是 Gateway 自己的 `bash` 工具起的：`KOMO_RUN` 只有那里会设（§4）。
///
/// 在那里面同步地 `stop` / `restart` 等于让 Gateway 停掉正在跑这条命令的自己：停机要等
/// 手上的调用收尾，而那个调用正等着 Gateway 停下——互相等到服务管理器动手杀，这次调用的
/// 结果永远落不了盘；新 Gateway 起来时这条命令还在等它就绪，于是恢复扫描看见"上一代的
/// 子进程还活着"，把这条 Run 停在等人上（2026-10-13 实测，TUI 里 `!komo gateway restart`
/// 转了两分钟）。所以这里要改走 [`defer`]。
pub fn inside_gateway() -> bool {
    std::env::var_os("KOMO_RUN").is_some()
}

/// 推迟到这条命令结束之后才做的那件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deferred {
    Stop,
    Restart,
}

impl Deferred {
    fn verb(self) -> &'static str {
        match self {
            Deferred::Stop => "stop",
            Deferred::Restart => "restart",
        }
    }
}

/// 交给这条命令之外的人、在它结束之后再停 / 重启（见 [`inside_gateway`]）。返回交给了谁。
///
/// - launchd：起一个**脱离进程组**的 `komo gateway <verb> --after-pid <本进程>`，它等本进程
///   退出、调用结果落盘之后再动手。自己的进程组 = `bootout` 不连它一起带走（实测：shell
///   工具起的进程组在 Gateway 停下之后还活着）；输出写 `logs/gateway-restart.log`，不占
///   bash 工具的管道（占着的话那次调用要等它结束才收得了尾）。
/// - systemd：后台进程躲不过 `stop`——它在 Gateway 的 cgroup 里，一起被杀。所以让 systemd
///   自己做：单元先按本进程的环境重写（与 [`start`] 一样刷新 `PATH`），再用
///   `systemd-run --on-active` 挂一个两秒后执行的 `systemctl --user <verb>`。
pub fn defer(home_dir: &Path, komo_home: &Path, what: Deferred) -> Result<String, UnitError> {
    ensure_owns(home_dir, komo_home)?;
    match manager() {
        Manager::Launchd => spawn_after_exit(komo_home, what),
        Manager::Systemd => {
            if what == Deferred::Restart {
                install(home_dir, komo_home)?;
                run("systemctl", &["--user", "daemon-reload"])?;
            }
            let unit = format!("{UNIT}-{}-{}", what.verb(), std::process::id());
            run(
                "systemd-run",
                &[
                    "--user",
                    "--collect",
                    "--on-active=2",
                    &format!("--unit={unit}"),
                    "systemctl",
                    "--user",
                    what.verb(),
                    &format!("{UNIT}.service"),
                ],
            )?;
            Ok(format!("systemd 定时器 {unit}"))
        }
        Manager::None => Err(UnitError::NoManager),
    }
}

#[cfg(unix)]
fn spawn_after_exit(komo_home: &Path, what: Deferred) -> Result<String, UnitError> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("komo"));
    let log = komo_home.join("logs").join("gateway-restart.log");
    let output = || -> Stdio {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null())
    };
    let child = Command::new(&exe)
        .args(["gateway", what.verb(), "--after-pid"])
        .arg(std::process::id().to_string())
        .env_remove("KOMO_RUN")
        .env_remove("KOMO_SESSION")
        .env_remove("KOMO_CALL")
        .stdin(Stdio::null())
        .stdout(output())
        .stderr(output())
        .process_group(0)
        .spawn()
        .map_err(|error| UnitError::Command {
            command: format!("{} gateway {}", exe.display(), what.verb()),
            message: error.to_string(),
        })?;
    Ok(format!("后台进程 {}，输出在 {}", child.id(), log.display()))
}

#[cfg(not(unix))]
fn spawn_after_exit(_komo_home: &Path, _what: Deferred) -> Result<String, UnitError> {
    Err(UnitError::NoManager)
}

/// 等 `pid` 退出（[`defer`] 起的那个后台进程用）：最多等 `limit`，等不到也照常往下做——
/// 一条卡住的命令不该让 `restart` 永远不发生。`kill -0` 而不是 libc：依赖清单里没有 libc。
pub fn wait_for_exit(pid: u32, limit: std::time::Duration) {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !alive {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// 服务管理器眼里它是什么状态。**不隐式启动。**
pub fn status() -> Result<String, UnitError> {
    match manager() {
        Manager::Launchd => output("launchctl", &["print", &format!("gui/{}/{LABEL}", uid())]),
        Manager::Systemd => output("systemctl", &["--user", "is-active", UNIT]),
        Manager::None => Err(UnitError::NoManager),
    }
}

fn uid() -> u32 {
    // `id -u` 而不是 libc：依赖清单里没有 libc（§13.4）。
    output("id", &["-u"])
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(501)
}

fn run(program: &str, args: &[&str]) -> Result<(), UnitError> {
    output(program, args).map(|_| ())
}

fn output(program: &str, args: &[&str]) -> Result<String, UnitError> {
    let result = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| UnitError::Command {
            command: format!("{program} {}", args.join(" ")),
            message: error.to_string(),
        })?;
    let stdout = String::from_utf8_lossy(&result.stdout).to_string();
    if result.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&result.stderr).to_string();
    Err(UnitError::Command {
        command: format!("{program} {}", args.join(" ")),
        message: if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 后台进程等发起命令退出：退出了就往下走，不等满时限；等不到也不会永远挂着。
    #[test]
    fn waiting_for_the_caller_returns_when_it_exits_and_gives_up_at_the_limit() {
        let mut child = Command::new("sleep").arg("0.3").spawn().unwrap();
        let pid = child.id();
        let reaper = std::thread::spawn(move || child.wait());
        let started = std::time::Instant::now();
        wait_for_exit(pid, std::time::Duration::from_secs(10));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        reaper.join().unwrap().unwrap();

        let mut stuck = Command::new("sleep").arg("30").spawn().unwrap();
        let started = std::time::Instant::now();
        wait_for_exit(stuck.id(), std::time::Duration::from_millis(300));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        stuck.kill().unwrap();
        stuck.wait().unwrap();
    }

    #[test]
    fn a_systemd_unit_runs_the_foreground_form() {
        let text = unit_text(
            Manager::Systemd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/home/u/.komo"),
            Path::new("/home/u/.komo/logs"),
            None,
        );
        assert!(
            text.contains("ExecStart=/usr/local/bin/komo gateway --foreground"),
            "{text}"
        );
        assert!(text.contains("KOMO_HOME=/home/u/.komo"), "{text}");
    }

    /// **单元文件里一个凭证都没有**（§12：`.env` 由 Gateway 自己读）。
    ///
    /// 断言的是"没有"，所以要拿真的会出现在 `.env` 里的那几个名字去比——一个只检查
    /// "不含 `.env` 三个字"的测试挡不住任何东西。
    #[test]
    fn no_unit_file_carries_anything_from_dot_env() {
        // 假的 `.env` 内容：名字与值都用真实形状。
        let secrets = [
            ("KOMO_LLM_API_KEY", "sk-live-0123456789abcdef"),
            ("TELEGRAM_BOT_TOKEN", "1234567:AAH-live-token"),
            ("MEMOS_TOKEN", "eyJhbGciOiJIUzI1NiJ9.live"),
            ("FEISHU_APP_SECRET", "live-app-secret"),
        ];
        for manager in [Manager::Systemd, Manager::Launchd] {
            let text = unit_text(
                manager,
                Path::new("/usr/local/bin/komo"),
                Path::new("/home/u/.komo"),
                Path::new("/home/u/.komo/logs"),
                Some("/usr/bin:/bin"),
            );
            for (name, value) in secrets {
                assert!(
                    !text.contains(value),
                    "{manager:?} 的单元里出现了凭证：{text}"
                );
                assert!(
                    !text.contains(name),
                    "{manager:?} 的单元里连凭证的变量名都不该有：{text}"
                );
            }
            // 唯一该有的那个环境变量，以及那句说明。
            assert!(text.contains("KOMO_HOME"), "{text}");
            assert_eq!(
                text.matches("KOMO_HOME").count(),
                2,
                "一次设置 + 一次注释里提到它，再多就是别处又设了一遍：{text}"
            );
            assert!(
                text.contains("/.env，由 Gateway 自己读取，不进本文件"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_launchd_job_runs_the_foreground_form_too() {
        let text = unit_text(
            Manager::Launchd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/Users/u/.komo"),
            Path::new("/Users/u/.komo/logs"),
            None,
        );
        assert!(text.contains("<string>--foreground</string>"), "{text}");
        assert!(text.contains(LABEL), "{text}");
    }

    /// 单元名是全局的：**只有默认数据目录**拥有它（2026-09-21 那次事故的回归靶子）。
    #[test]
    fn only_the_default_home_owns_the_unit() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let default = default_home(home);
        std::fs::create_dir_all(&default).unwrap();

        assert!(owns_unit(home, &default), "默认数据目录");
        // 软链接指到同一处也算——`KOMO_HOME` 怎么写是操作者的事。
        std::os::unix::fs::symlink(&default, home.join("komo-link")).unwrap();
        assert!(
            owns_unit(home, &home.join("komo-link")),
            "解析到同一处就该算同一个数据目录"
        );
        assert!(!owns_unit(home, &home.join("komo-cfg-upgrade")), "非默认");
        assert!(
            !owns_unit(home, Path::new("/tmp/komo-cfg-upgrade")),
            "非默认"
        );
    }

    /// 非默认数据目录**一个字节都不许动**那个单元文件——事故那天它是被改写了，
    /// 然后现役服务被换成了一份 debug 构建 + 沙箱数据目录。
    #[test]
    fn a_non_default_home_never_rewrites_the_unit() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let unit = unit_path(home);
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        let sentinel = "哨兵：现役那一份单元的内容\n";
        std::fs::write(&unit, sentinel).unwrap();

        let other = home.join("komo-cfg-upgrade");
        std::fs::create_dir_all(&other).unwrap();
        let error = install(home, &other).unwrap_err();
        assert!(
            matches!(error, UnitError::NotTheDefaultHome { .. }),
            "{error}"
        );
        assert!(start(home, &other).is_err());
        // 停也一并拦下：停的同样是那个全局单元，不是"这个数据目录的服务"。
        assert!(stop(home, &other).is_err());
        assert_eq!(
            std::fs::read_to_string(&unit).unwrap(),
            sentinel,
            "非默认数据目录改写了现役单元"
        );
    }

    /// `status` 要说得出这个单元在服务哪个数据目录（两种服务管理器都读得出来）。
    #[test]
    fn the_unit_says_which_data_directory_it_serves() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let served = home.join(".komo");
        let unit = unit_path(home);
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();

        for manager in [Manager::Systemd, Manager::Launchd] {
            std::fs::write(
                &unit,
                unit_text(
                    manager,
                    Path::new("/usr/local/bin/komo"),
                    &served,
                    &served,
                    Some("/opt/homebrew/bin:/usr/bin"),
                ),
            )
            .unwrap();
            assert_eq!(
                installed_home(home).as_deref(),
                Some(served.as_path()),
                "{manager:?}"
            );
        }
        assert_eq!(installed_home(&home.join("nope")), None, "没有单元文件");
    }

    /// 2026-09-24：单元只设 `KOMO_HOME` 时，shell 子进程只有服务管理器的默认 `PATH`，
    /// `komo` / `rg` 都找不到。写单元的 CLI 的 `PATH` 要原样进单元。
    #[test]
    fn the_unit_carries_the_writers_path() {
        let path = "/Users/u/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin";
        let launchd = unit_text(
            Manager::Launchd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/Users/u/.komo"),
            Path::new("/Users/u/.komo/logs"),
            Some(path),
        );
        assert!(
            launchd.contains(&format!("<key>PATH</key><string>{path}</string>")),
            "{launchd}"
        );
        let systemd = unit_text(
            Manager::Systemd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/home/u/.komo"),
            Path::new("/home/u/.komo/logs"),
            Some(path),
        );
        assert!(
            systemd.contains(&format!("Environment=\"PATH={path}\"\n")),
            "{systemd}"
        );
    }

    #[test]
    fn an_absent_or_empty_path_is_left_out_not_invented() {
        for manager in [Manager::Systemd, Manager::Launchd] {
            for path in [None, Some("")] {
                let text = unit_text(
                    manager,
                    Path::new("/usr/local/bin/komo"),
                    Path::new("/home/u/.komo"),
                    Path::new("/home/u/.komo/logs"),
                    path,
                );
                assert!(
                    !text.contains("PATH=") && !text.contains("<key>PATH</key>"),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn path_values_are_escaped_for_each_format() {
        let path = "/Users/u/My Tools/bin:/a&b<c>:/100%/x\\y\"z";
        let launchd = unit_text(
            Manager::Launchd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/Users/u/.komo"),
            Path::new("/Users/u/.komo/logs"),
            Some(path),
        );
        assert!(
            launchd.contains(
                "<key>PATH</key><string>/Users/u/My Tools/bin:/a&amp;b&lt;c&gt;:/100%/x\\y\"z</string>"
            ),
            "{launchd}"
        );
        let systemd = unit_text(
            Manager::Systemd,
            Path::new("/usr/local/bin/komo"),
            Path::new("/home/u/.komo"),
            Path::new("/home/u/.komo/logs"),
            Some(path),
        );
        assert!(
            systemd.contains(
                "Environment=\"PATH=/Users/u/My Tools/bin:/a&b<c>:/100%%/x\\\\y\\\"z\"\n"
            ),
            "{systemd}"
        );
    }
}

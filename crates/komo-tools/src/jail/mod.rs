//! 写代码的 worker 的沙箱（`docs/sandbox.md`）：每个任务一份代码副本，命令在 bwrap 里跑。
//!
//! 是不是沙箱任务只看工作目录：`{data_dir}/worktrees/w-…` 就是。工作目录由派出时定下，模型改不了；所以
//! 这里没有"忘了套上"这条路——目录在那里面，要么在沙箱里跑，要么报错（[`Jails::for_dir`]）。
//!
//! 沙箱里只有：系统工具（只读）、工具链（只读）、这份代码、任务自己的家目录和 `/tmp`。家目录里的密钥、
//! Komo 的数据、别的任务都不挂进去。没有网卡，只有一个 unix socket 通到按名单放行的代理（[`net`]）。
//!
//! 代码副本归任务随便写，连 `.git/config` 也是，所以宿主也**不能**直接在里面跑 git（过滤器、hook 会在
//! 沙箱外执行），要跑就用 [`Jail::command`]。`read` / `edit` 在 Gateway 进程里执行，由 [`Confined`] 拦；
//! 别处要在副本里开文件的，用 [`open_real`](crate::tools::paths::open_real) 核对打开的是哪一个。

pub mod confined;
pub mod net;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use confined::Confined;
use serde::{Deserialize, Serialize};

use crate::tools::paths::real_root;

/// 代码副本所在的目录名，以及放任务家目录、临时目录和登记的目录名（都在数据目录下）。
pub const WORKTREES: &str = "worktrees";
const SANDBOXES: &str = "sandboxes";
/// 沙箱里转发用的 `komo` 挂在这里。
const HELPER: &str = "/run/komo/komo";
/// 沙箱里代理 socket 的位置。
const NET_SOCK: &str = "/run/komo/net.sock";
/// 沙箱里转发监听的端口：每条命令有自己的网络空间，不会撞。
const NET_PORT: u16 = 3128;
const NO_BWRAP: &str = "写代码的任务要在沙箱里跑，这台机器上没有 bwrap（Debian / Ubuntu：apt install bubblewrap）。\
    实在不要沙箱：[execution] task_sandbox = false";
/// 一条命令最多这么多进程。
const MAX_PROCESSES: u32 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JailSettings {
    pub enabled: bool,
    pub data_dir: PathBuf,
    /// 内存上限（MiB）与 CPU 核数；0 = 不限。
    pub memory_mib: u64,
    pub cpus: u32,
}

/// 现读现用的沙箱设置（配置热重载立刻生效）。
#[derive(Clone)]
pub struct Jails {
    settings: Arc<dyn Fn() -> JailSettings + Send + Sync>,
    /// 去哪找 bwrap（测试换成找不到、起不来的）。
    bwrap: fn() -> Option<PathBuf>,
}

/// 一份代码副本从哪来，记在 `sandboxes/<名>/source.json`：任务看不到也改不了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// 原来的仓库，交回时分支取到这里。
    pub repo: PathBuf,
    /// 副本借用的对象库，只读挂进沙箱；`None` = 副本自己是全的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objects: Option<PathBuf>,
    /// 起点提交。
    pub start: String,
}

impl Source {
    /// 副本 `root` 的来历；不是任务的副本、或没记下就是 `None`。
    pub fn of(root: &Path) -> Option<Self> {
        let text = std::fs::read(state_dir(root).join("source.json")).ok()?;
        serde_json::from_slice(&text).ok()
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let dir = state_dir(root);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("source.json"), serde_json::to_vec(self)?)
    }
}

/// 任务的家目录、临时目录和来历放在哪：`{data_dir}/sandboxes/<名>`，不在代码副本里。
pub fn state_dir(root: &Path) -> PathBuf {
    let data = root.parent().and_then(Path::parent).unwrap_or(root);
    data.join(SANDBOXES)
        .join(root.file_name().unwrap_or_default())
}

/// `dir` 是不是一份任务的代码副本（或在它里面）；是就给出副本的根。
pub fn root_of(data_dir: &Path, dir: &Path) -> Option<PathBuf> {
    let base = real_root(data_dir).join(WORKTREES);
    let dir = real_root(dir);
    let name = dir.strip_prefix(&base).ok()?.components().next()?;
    Some(base.join(name))
}

/// 一个任务的沙箱。
#[derive(Debug, Clone)]
pub struct Jail {
    /// 代码副本。
    pub root: PathBuf,
    /// 任务的家目录与 `/tmp`，跨命令保留。
    home: PathBuf,
    tmp: PathBuf,
    sock: PathBuf,
    bwrap: PathBuf,
    /// 转发用的 `komo`；没有就完全断网。
    helper: Option<PathBuf>,
    objects: Option<PathBuf>,
    limits: Limits,
    /// 除 `/usr` 外只读挂上的工具目录。
    toolchains: Vec<PathBuf>,
    path: String,
    rustup: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Limits {
    memory_mib: u64,
    cpus: u32,
}

impl Jails {
    pub fn new(settings: impl Fn() -> JailSettings + Send + Sync + 'static) -> Self {
        Self {
            settings: Arc::new(settings),
            bwrap: find_bwrap,
        }
    }

    /// 在 `dir` 干活的命令该用的沙箱。不是任务的目录、或用户关掉了沙箱是 `None`；该有却起不来是 `Err`。
    pub fn for_dir(&self, dir: &Path) -> Result<Option<Jail>, String> {
        let settings = (self.settings)();
        match root_of(&settings.data_dir, dir) {
            Some(root) if settings.enabled => open(&settings, (self.bwrap)(), root).map(Some),
            _ => Ok(None),
        }
    }

    /// 代理 socket 在宿主上的位置。
    pub fn socket(&self) -> PathBuf {
        socket(&(self.settings)().data_dir)
    }

    pub fn enabled(&self) -> bool {
        (self.settings)().enabled
    }

    /// 派任务前试跑一次：bwrap、资源限制哪个起不来都在这里说清楚。关掉了沙箱就不试。
    pub async fn check(&self) -> Result<(), String> {
        let settings = (self.settings)();
        if !settings.enabled {
            return Ok(());
        }
        let root = real_root(&settings.data_dir).join(WORKTREES).join("probe");
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("建不了 {}：{error}", root.display()))?;
        let jail = open(&settings, (self.bwrap)(), root)?;
        let output = jail
            .command(&jail.root, "/bin/sh", &["-c", "true"], &[])
            .output()
            .await
            .map_err(|error| format!("沙箱起不来：{error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let hint = if jail.limits.any() && why.contains("bus") {
            "。限内存和 CPU 要用户级 systemd：sudo loginctl enable-linger $USER"
        } else {
            ""
        };
        Err(format!("沙箱起不来：{why}{hint}"))
    }
}

fn socket(data_dir: &Path) -> PathBuf {
    data_dir.join(SANDBOXES).join("net.sock")
}

fn open(settings: &JailSettings, bwrap: Option<PathBuf>, root: PathBuf) -> Result<Jail, String> {
    let bwrap = bwrap.ok_or(NO_BWRAP)?;
    let state = state_dir(&root);
    let (home, tmp) = (state.join("home"), state.join("tmp"));
    for dir in [&home, &tmp] {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("建不了 {}：{error}", dir.display()))?;
    }
    let (toolchains, path, rustup) = toolchains();
    Ok(Jail {
        objects: Source::of(&root).and_then(|source| source.objects),
        root,
        home,
        tmp,
        sock: socket(&settings.data_dir),
        bwrap,
        helper: helper(),
        limits: Limits {
            memory_mib: settings.memory_mib,
            cpus: settings.cpus,
        },
        toolchains,
        path,
        rustup,
    })
}

impl Limits {
    fn any(self) -> bool {
        self.memory_mib > 0 || self.cpus > 0
    }

    /// 包在 bwrap 外面的 `systemd-run`：一条命令一个 scope，内存、CPU、进程数由内核管。
    fn prefix(self) -> Vec<String> {
        if !self.any() {
            return Vec::new();
        }
        let mut args: Vec<String> = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice=komotask.slice",
        ]
        .map(str::to_owned)
        .into();
        args.push(format!("--property=TasksMax={MAX_PROCESSES}"));
        if self.memory_mib > 0 {
            args.push(format!("--property=MemoryMax={}M", self.memory_mib));
            args.push("--property=MemorySwapMax=0".into());
        }
        if self.cpus > 0 {
            args.push(format!("--property=CPUQuota={}%", self.cpus * 100));
        }
        args.push("--".into());
        args
    }
}

impl Jail {
    /// 一条 shell 命令：给模型用，联网走代理。`read_only` 是额外只读挂上的目录；`writable` 为假时
    /// 代码副本也只读（只读档位的 bot）。
    pub fn shell(
        &self,
        cwd: &Path,
        shell: &str,
        command: &str,
        read_only: &[PathBuf],
        writable: bool,
    ) -> (String, Vec<String>) {
        let mut args = self.base(cwd, read_only, &[], writable);
        if let Some(helper) = &self.helper {
            args.extend(bind("--ro-bind", helper, HELPER));
            args.extend(bind("--ro-bind-try", &self.sock, NET_SOCK));
        }
        args.push("--".into());
        if self.helper.is_some() {
            let port = NET_PORT.to_string();
            args.extend([HELPER, "__task-net", NET_SOCK, &port, "--"].map(str::to_owned));
        }
        // 以 `-c <脚本>` 结尾：`run_child` 靠它认出构建命令去排队。
        args.extend([shell, "-c", command].map(str::to_owned));
        let program = args.remove(0);
        (program, args)
    }

    /// 命令的环境：不从 Gateway 带任何东西进来。
    pub fn env(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = [
            ("PATH", self.path.as_str()),
            ("LANG", "C.UTF-8"),
            ("TERM", "dumb"),
            ("USER", "komo"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .into();
        env.insert("HOME".into(), self.home.to_string_lossy().into_owned());
        if let Some(rustup) = &self.rustup {
            let rustup = rustup.to_string_lossy().into_owned();
            env.insert("RUSTUP_HOME".into(), rustup);
        }
        if self.helper.is_some() {
            let proxy = format!("http://127.0.0.1:{NET_PORT}");
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                env.insert(key.into(), proxy.clone());
            }
            for key in ["NO_PROXY", "no_proxy"] {
                env.insert(key.into(), "localhost,127.0.0.1,::1".into());
            }
            env.insert("NODE_USE_ENV_PROXY".into(), "1".into());
        }
        if self.limits.any() {
            // `systemd-run --user` 靠它找到用户级 systemd；目录本身没挂进沙箱。
            env.insert("XDG_RUNTIME_DIR".into(), runtime_dir());
        }
        env
    }

    /// 宿主自己要在代码副本里跑的命令（git）：同一个沙箱，断网。`writable` 是额外可写的目录。
    pub fn command(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
        writable: &[PathBuf],
    ) -> tokio::process::Command {
        let mut all = self.base(cwd, &[], writable, true);
        all.push("--".into());
        all.push(program.into());
        all.extend(args.iter().map(|arg| (*arg).to_owned()));
        let mut command = tokio::process::Command::new(all.remove(0));
        command
            .args(all)
            .env_clear()
            .envs(self.env())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// `[systemd-run …] bwrap …` 到 `--` 之前。
    fn base(
        &self,
        cwd: &Path,
        read_only: &[PathBuf],
        extra: &[PathBuf],
        writable: bool,
    ) -> Vec<String> {
        let mut args = self.limits.prefix();
        args.push(self.bwrap.to_string_lossy().into_owned());
        args.extend(
            [
                "--unshare-user",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--unshare-net",
                "--unshare-cgroup-try",
                "--disable-userns",
                "--cap-drop",
                "ALL",
                "--new-session",
                "--die-with-parent",
                "--unsetenv",
                "XDG_RUNTIME_DIR",
                "--ro-bind",
                "/usr",
                "/usr",
            ]
            .map(str::to_owned),
        );
        for dir in ["/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"] {
            match std::fs::read_link(dir) {
                Ok(target) => args.extend(bind("--symlink", &target, dir)),
                Err(_) => args.extend(bind("--ro-bind-try", Path::new(dir), dir)),
            }
        }
        // `/etc` 只挂跑程序要的几样，机器自己的配置不给看。
        for file in ETC {
            args.extend(bind("--ro-bind-try", Path::new(file), file));
        }
        args.extend(["--proc", "/proc", "--dev", "/dev"].map(str::to_owned));
        args.extend(bind("--bind", &self.tmp, "/tmp"));
        let read_only = self.toolchains.iter().chain(&self.objects).chain(read_only);
        for path in read_only {
            args.extend(bind("--ro-bind-try", path, &path.to_string_lossy()));
        }
        let code = if writable { "--bind" } else { "--ro-bind" };
        args.extend(bind(code, &self.root, &self.root.to_string_lossy()));
        for path in std::iter::once(&self.home).chain(extra) {
            args.extend(bind("--bind", path, &path.to_string_lossy()));
        }
        args.extend(["--chdir".into(), cwd.to_string_lossy().into_owned()]);
        args
    }
}

const ETC: &[&str] = &[
    "/etc/passwd",
    "/etc/group",
    "/etc/nsswitch.conf",
    "/etc/hosts",
    "/etc/localtime",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/alternatives",
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
];

fn bind(flag: &str, from: &Path, to: &str) -> [String; 3] {
    [
        flag.to_owned(),
        from.to_string_lossy().into_owned(),
        to.to_owned(),
    ]
}

fn runtime_dir() -> String {
    // SAFETY: `getuid` 不会失败，也不碰内存。
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    format!("/run/user/{uid}")
}

/// 先认装在 `komo` 旁边的 `komo-bwrap`（只给任务用），再认系统里的。
fn find_bwrap() -> Option<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("komo-bwrap")));
    beside
        .into_iter()
        .chain(["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"].map(PathBuf::from))
        .find(|path| path.is_file())
}

impl Jail {
    /// `path`（真实路径）任务自己读写得到：代码副本或它的家目录里。
    pub fn owns(&self, path: &Path) -> bool {
        path.starts_with(&self.root) || path.starts_with(&self.home)
    }
}

#[cfg(not(any(test, feature = "test-support")))]
fn helper() -> Option<PathBuf> {
    // 升级时旧文件被换掉，`/proc/self/exe` 会带上 " (deleted)"；同一路径上的新文件照样能用。
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy().into_owned();
    Some(PathBuf::from(text.trim_end_matches(" (deleted)")))
}

/// 测试进程自己不是 `komo`：填了 `komo` 在哪才有转发，否则完全断网。
#[cfg(any(test, feature = "test-support"))]
pub static TEST_HELPER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[cfg(any(test, feature = "test-support"))]
fn helper() -> Option<PathBuf> {
    TEST_HELPER.get().cloned()
}

/// `/usr` 之外常见的工具链：rustup / cargo 的 bin，与家目录里单独装的 node。
fn toolchains() -> (Vec<PathBuf>, String, Option<PathBuf>) {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut binds = Vec::new();
    let mut path = Vec::new();
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".rustup"));
    let cargo = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"))
        .join("bin");
    let rustup = rustup.is_dir().then_some(rustup);
    if let Some(rustup) = &rustup {
        binds.push(rustup.clone());
    }
    if cargo.is_dir() {
        path.push(cargo.to_string_lossy().into_owned());
        binds.push(cargo);
    }
    if let Ok(node) = std::fs::canonicalize(home.join(".local/node")) {
        path.push(node.join("bin").to_string_lossy().into_owned());
        binds.push(node);
    }
    path.extend(
        [
            "/usr/local/go/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
        ]
        .map(str::to_owned),
    );
    (binds, path.join(":"), rustup)
}

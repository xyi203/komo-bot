//! `bash`：命令、工作目录、超时；返回退出码和输出。**管理进程组、完整落盘、支持
//! 取消**（§4）。
//!
//! 取消不是"不再等它"：Tokio 不会因为 handle 被丢掉就结束进程，而 `Child::kill` 只
//! 杀直接子进程——`sh -c 'sleep 30 &'` 的孙子进程会留在系统里。所以命令跑在**自己的
//! 进程组**里，取消时信号发给整个组，然后等回收（实现在 [`super::process`]）。
//!
//! 恢复方式是 [`RecoveryMode::NoSafeRecovery`]：任意命令不能仅凭名称被判定安全
//! （§8.6）。重启后不重跑，中断结果连同已落盘的部分输出交给模型——好过把 `deploy.sh`
//! 再跑一遍。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::agent::SandboxMode;
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::OperationId;
#[cfg(test)]
use komo_kernel::types::plan::Replay;
use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanSource, PlanVersions, RecoveryMode};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::{Deserialize, Serialize};

use super::detach::{DetachSlot, DetachedCall, long_sleep, tail_lines};
use super::process::{ChildRegistration, ChildSpec, Driven, ProcessError, run_child_detachable};
use super::protect::Protected;
use super::{normalized, parse_args, plan_time};
use crate::jail::{Jail, Jails};
use crate::vault::{Masker, SecretEnv, SecretSource};

/// 一条命令默认跑多久。
pub const DEFAULT_TIMEOUT_SECS: u64 = 120;
/// 主动看看里拒绝不在白名单或含管道/`$(...)`/重定向的命令时的提示（`docs/lean.md` §7.6）。
pub const LOOK_AROUND_REFUSAL: &str =
    "这是只读的主动看看，这条命令不能跑，不要重试；需要就写成建议（komo suggest add）";
/// 默认把输出完整写进已有的 `tool-output`；模型视图的 30 KiB / 2000 行限制在 kernel
/// 投影里执行。
pub const DEFAULT_OUTPUT_LIMIT: u64 = u64::MAX;
/// 用户插话后，前台命令至少跑这么久才提前转后台：几秒就完的命令照常跑完。
const INTERJECT_GRACE: Duration = Duration::from_secs(3);

/// 交给子进程的**明确**环境变量。继承整个环境等于把 API key 交给任意脚本。
const INHERITED: &[&str] = &["PATH", "HOME", "LANG", "LC_ALL", "TZ", "USER", "TMPDIR"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashArgs {
    pub command: String,
    /// 工作目录；相对路径按上下文的 cwd 解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// 要用的保险库密钥的名字。计划会落盘，所以这里只有名字，值在起进程时才取。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashResult {
    pub command: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub timed_out: bool,
    /// 调用方明确设置了存储上限且输出超过预算；默认不会截断落盘正文。
    #[serde(default)]
    pub output_truncated: bool,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
    /// 首尾摘录。完整 stdout / stderr 在这次尝试的输出目录里。
    pub stdout_excerpt: String,
    pub stderr_excerpt: String,
    /// 命令转到了后台，值是它的 id（和后台作业登记同一个 id 空间）。这次调用没有退出码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached: Option<String>,
    /// 转后台时的短号（`komo bg stop <短号>`），codemode 脚本的正文里用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached_short: Option<String>,
}

/// 一条 shell 命令的执行计划**形状**：工具名、操作、命令正文的版本快照、恢复方式。
///
/// **唯一的构造处**：[`BashTool::prepare`] 与 `then_run`（经 [`plan_for_call`]）都调它
/// ——手写第二份迟早会在几处之间长出一条缝（§10）。`run` / `tool_call` 不在这里填：那两个
/// 字段来自一次具体的调用。
pub fn plan_for(source: PlanSource, cwd: PathBuf, command: &str) -> ExecutionPlan {
    ExecutionPlan {
        operation_id: OperationId::new_at(plan_time()),
        source,
        tool: "bash".into(),
        operation: Operation::ShellCommand {
            command: command.to_string(),
        },
        run: None,
        tool_call: None,
        args: serde_json::json!({ "command": command }),
        cwd: Some(cwd),
        // 命令会碰哪些文件，在跑起来之前不知道——所以不编造目标。规则按
        // `ShellCommand` 与命令正文匹配，不按路径。
        targets: vec![],
        versions: PlanVersions {
            // 命令正文的快照：命令改一个字节，计划就是另一份（§7.2）。
            code: Some(ContentHash::of_str(command)),
            ..Default::default()
        },
        recovery: RecoveryMode::NoSafeRecovery,
    }
}

/// 一次具体调用的 shell 计划：[`plan_for`] 加上这次调用的 Run / ToolCall 与完整参数。
///
/// `bash` 自己的 `prepare` 与 `edit` / `write` 的 `then_run`（[`super::fusion`]）共用它：
/// 第二步就是一条普通的 shell 计划，账本里与单独一次 `bash` 同一个形状。
pub fn plan_for_call(args: &BashArgs, ctx: &ToolContext) -> Result<ExecutionPlan, ToolError> {
    if args.command.trim().is_empty() {
        return Err(ToolError::InvalidArguments {
            message: "command 不能是空串".into(),
        });
    }
    let cwd = match &args.cwd {
        Some(raw) => super::paths::resolve(raw, &ctx.cwd)?,
        None => ctx.cwd.clone(),
    };
    let mut plan = plan_for(ctx.source.clone(), cwd, &args.command);
    plan.run = Some(ctx.run.clone());
    plan.tool_call = Some(ctx.call.clone());
    // 完整的原始参数（可能带 `cwd` / `timeout_secs`），不是 `plan_for` 那份精简的。
    plan.args = normalized(args)?;
    Ok(plan)
}

pub struct BashTool {
    default_timeout: Duration,
    output_limit: u64,
    shell: String,
    /// 在册登记（§8.7）。`None` = 不登记。
    register: Option<ChildRegistration>,
    /// 数据目录只读挂载。`None` = 直接跑（没给名单，或这台机器上 bwrap 用不了）。
    sandbox: Option<Sandbox>,
    /// Gateway 的数据目录，作为 `KOMO_HOME` 交给子进程（附录 C.3.3）。`None` = 不带。
    komo_home: Option<PathBuf>,
    /// 转后台的接手方（Gateway 装配）。空 = 不转。
    detach: Option<Arc<DetachSlot>>,
    /// 写代码的任务的沙箱（`docs/sandbox.md`）：工作目录是任务的代码副本时换成它，不看上面的档位。
    jails: Option<Jails>,
    /// 保险库（`docs/vault.md`）。`None` = 没有接，点名要密钥的命令报错。
    vault: Option<Arc<dyn SecretSource>>,
}

/// 用 bwrap 按 Agent 的沙箱档位包一层再跑命令（`docs/lean.md` §2.3）。
///
/// 只在 Linux 上生效，macOS 无写保护（`bwrap` 不存在时直接跑）；bwrap 会设 no_new_privs，
/// 命令里的 `sudo` / setuid 程序因此跑不了。
#[derive(Debug, Clone)]
struct Sandbox {
    bwrap: PathBuf,
    protected: Protected,
}

fn probe_bwrap() -> Option<PathBuf> {
    static BWRAP: OnceLock<Option<PathBuf>> = OnceLock::new();
    BWRAP
        .get_or_init(|| {
            let bwrap = ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
                .into_iter()
                .map(PathBuf::from)
                .find(|path| path.is_file())?;
            let works = std::process::Command::new(&bwrap)
                .args(["--dev-bind", "/", "/", "--", "/bin/sh", "-c", "true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !works {
                tracing::warn!(bwrap = %bwrap.display(), "bwrap 起不来，shell 不挂沙箱保护");
                return None;
            }
            Some(bwrap)
        })
        .clone()
}

fn ssh_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
    let ssh = PathBuf::from(home).join(".ssh");
    std::fs::canonicalize(&ssh)
        .ok()
        .filter(|path| path.is_dir())
}

fn writable_roots(ctx: &ToolContext) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = ctx
        .roots
        .iter()
        .filter(|root| root.writable)
        .map(|root| root.path.clone())
        .collect();
    if roots.is_empty() {
        vec![ctx.cwd.clone()]
    } else {
        roots
    }
}

fn read_only_roots(ctx: &ToolContext) -> Vec<PathBuf> {
    ctx.roots
        .iter()
        .filter(|root| !root.writable && root.path.exists())
        .map(|root| root.path.clone())
        .collect()
}

/// 按沙箱档位拼出 `bwrap` 参数；返回 `None` 表示直接跑 shell（`full` 且无受保护路径）。
fn bwrap_args(
    mode: SandboxMode,
    protected: &[PathBuf],
    writable_roots: &[PathBuf],
    read_only_roots: &[PathBuf],
    ssh_dir: Option<&Path>,
    shell: &str,
    command: &str,
) -> Option<Vec<String>> {
    let mut args = match mode {
        SandboxMode::Full => {
            if protected.is_empty() && read_only_roots.is_empty() {
                return None;
            }
            let mut args = vec!["--dev-bind".into(), "/".into(), "/".into()];
            for path in protected.iter().chain(read_only_roots) {
                let path = path.display().to_string();
                args.extend(["--ro-bind".into(), path.clone(), path]);
            }
            args
        }
        SandboxMode::WorkspaceWrite => {
            let mut args = vec![
                "--ro-bind".into(),
                "/".into(),
                "/".into(),
                "--dev".into(),
                "/dev".into(),
                "--tmpfs".into(),
                "/tmp".into(),
            ];
            for root in writable_roots {
                if root == Path::new("/") || root == Path::new("/tmp") || !root.exists() {
                    continue;
                }
                let path = root.display().to_string();
                args.extend(["--bind".into(), path.clone(), path]);
            }
            for path in protected.iter().chain(read_only_roots) {
                let path = path.display().to_string();
                args.extend(["--ro-bind".into(), path.clone(), path]);
            }
            if let Some(ssh) = ssh_dir {
                args.extend(["--tmpfs".into(), ssh.display().to_string()]);
            }
            args
        }
        SandboxMode::ReadOnly => {
            let mut args = vec![
                "--ro-bind".into(),
                "/".into(),
                "/".into(),
                "--dev".into(),
                "/dev".into(),
                "--tmpfs".into(),
                "/tmp".into(),
            ];
            // 避免测试或临时工作目录位于 /tmp 下时被 `--tmpfs /tmp` 盖掉，仍保留只读可见。
            for root in writable_roots {
                if root.starts_with("/tmp") && root != Path::new("/tmp") && root.exists() {
                    let path = root.display().to_string();
                    args.extend(["--ro-bind".into(), path.clone(), path]);
                }
            }
            for path in protected {
                let path = path.display().to_string();
                args.extend(["--ro-bind".into(), path.clone(), path]);
            }
            args
        }
    };
    args.extend([
        "--die-with-parent".into(),
        "--".into(),
        shell.into(),
        "-c".into(),
        command.into(),
    ]);
    Some(args)
}

impl Sandbox {
    /// 找得到 bwrap、而且在这台机器上真起得来（内核可能关了非特权 user namespace）才用。
    fn probe(protected: Protected) -> Option<Self> {
        let bwrap = probe_bwrap()?;
        Some(Self { bwrap, protected })
    }

    fn wrap(
        &self,
        mode: SandboxMode,
        writable_roots: &[PathBuf],
        read_only_roots: &[PathBuf],
        shell: &str,
        command: &str,
    ) -> Option<(String, Vec<String>)> {
        let protected = self.protected.existing();
        let ssh = matches!(mode, SandboxMode::WorkspaceWrite)
            .then(ssh_dir)
            .flatten();
        let args = bwrap_args(
            mode,
            &protected,
            writable_roots,
            read_only_roots,
            ssh.as_deref(),
            shell,
            command,
        )?;
        Some((self.bwrap.display().to_string(), args))
    }
}

/// 有 bash 用 bash：模型写的命令默认是 bash 的写法（`[[ ]]`、`<(…)`、数组），`/bin/sh`
/// 在 Debian 系是 dash，这些都跑不了。
fn default_shell() -> String {
    ["/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .unwrap_or("/bin/sh")
        .into()
}

impl std::fmt::Debug for BashTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BashTool")
            .field("shell", &self.shell)
            .field("default_timeout", &self.default_timeout)
            .field("sandbox", &self.sandbox)
            .finish_non_exhaustive()
    }
}

impl Default for BashTool {
    fn default() -> Self {
        Self::new()
    }
}

impl BashTool {
    pub fn new() -> Self {
        Self {
            default_timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            output_limit: DEFAULT_OUTPUT_LIMIT,
            shell: default_shell(),
            register: None,
            sandbox: Sandbox::probe(Protected::default()),
            komo_home: None,
            detach: None,
            jails: None,
            vault: None,
        }
    }

    pub fn with_vault(mut self, vault: Arc<dyn SecretSource>) -> Self {
        self.vault = Some(vault);
        self
    }

    fn masker(&self) -> Arc<Masker> {
        self.vault
            .as_ref()
            .map(|vault| vault.masker())
            .unwrap_or_default()
    }

    async fn secrets(&self, ctx: &ToolContext, names: &[String]) -> Result<SecretEnv, ToolError> {
        if names.is_empty() {
            return Ok(SecretEnv::default());
        }
        let Some(vault) = &self.vault else {
            return Err(ToolError::Failed {
                message: "这里没有接保险库，用不了 secrets".into(),
            });
        };
        vault
            .reveal(ctx, names)
            .await
            .map_err(|message| ToolError::Failed { message })
    }

    pub fn jailing(mut self, jails: Jails) -> Self {
        self.jails = Some(jails);
        self
    }

    /// 这次调用该在哪个任务的沙箱里跑。先看会话的工作目录：任务用 `cwd` 指到别的任务也还是在自己的沙箱里。
    fn jail(&self, ctx: &ToolContext, cwd: &Path) -> Result<Option<Jail>, ToolError> {
        let Some(jails) = &self.jails else {
            return Ok(None);
        };
        let jail = match jails.for_dir(&ctx.cwd) {
            Ok(None) => jails.for_dir(cwd),
            found => found,
        };
        jail.map_err(|message| ToolError::Failed { message })
    }

    /// 子进程里的 `komo` 靠 `KOMO_HOME` 找数据目录，没有它就落到 `~/.komo`，非默认数据目录的
    /// 实例里模型的自查命令会连到另一台 Gateway。这里要的是 Gateway **实际**用的目录，由
    /// 装配处算好递进来，不从环境继承（前台跑的 `KOMO_HOME=… komo gateway --foreground`
    /// 与配置里改过目录的都对）。它是路径，不是凭证。
    pub fn with_komo_home(mut self, home: PathBuf) -> Self {
        self.komo_home = Some(home);
        self
    }

    /// 对话会话里跑久了的命令交给这个槽里的接手方（`docs/slim.md` §5）。
    pub fn detaching(mut self, slot: Arc<DetachSlot>) -> Self {
        self.detach = Some(slot);
        self
    }

    /// 把这个工具起的子进程登记在册，恢复扫描才核实得了它们（§8.7）。
    pub fn registered(mut self, registration: ChildRegistration) -> Self {
        self.register = Some(registration);
        self
    }

    /// 把这些路径只读挂上再跑命令；bwrap 用不了时照旧直接跑（启动时探一次）。
    pub fn protecting(mut self, paths: Vec<PathBuf>) -> Self {
        self.sandbox = Sandbox::probe(Protected::new(paths));
        self
    }

    /// 按 `bash` 自己的规矩（bash、Agent 沙箱档位与数据目录只读挂载）起一条命令要的 [`ChildSpec`]。
    ///
    /// 不登记在册、不限输出：给后台作业用（`docs/slim.md` §5），它的进程不属于任何
    /// 一次调用，在册与收尾由它自己管。
    pub fn child_spec(
        &self,
        command: &str,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
        timeout: Duration,
        label: String,
        sandbox_mode: SandboxMode,
        writable_roots: &[PathBuf],
    ) -> ChildSpec {
        let (program, args) = self
            .sandbox
            .as_ref()
            .and_then(|sandbox| {
                sandbox.wrap(sandbox_mode, writable_roots, &[], &self.shell, command)
            })
            .unwrap_or_else(|| (self.shell.clone(), vec!["-c".into(), command.to_string()]));
        ChildSpec {
            program,
            args,
            cwd,
            env,
            secrets: SecretEnv::default(),
            masker: self.masker(),
            timeout,
            output_limit: u64::MAX,
            register: None,
            label,
        }
    }
}

#[async_trait]
impl Tool for BashTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "bash".into(),
            description:
                "在自己的进程组里跑一条 bash 命令，返回退出码与输出。默认在会话工作目录里跑，\
                 换目录给 cwd。git、构建、测试、跑程序走它。\n\
                 构建、下载、部署这类慢事照常写成一条命令，timeout_secs 按预计时长给足（省略 = 120）。\
                 要等一个状态（流水线、工单、部署进度）别在这里 sleep 轮询——用 komo automation create \
                 --every 5m --precheck '<命令>' --once 登记条件等待；对话会话里 10 秒以上的 sleep 会被拒绝。\n\
                 在跟用户对话的会话里，命令跑过 2 分钟还没完会自动转到后台：这次调用先返回「已转后台 #id」，\
                 跑完时退出码和输出尾部会作为一条消息交回这个会话。拿到「已转后台」就先回复用户、结束这一轮\
                 ——别 sleep 等它，也别再发命令去查；要停用 komo bg stop <id>。\n\
                 要接着做一串事、最后给结论用 komo worker start 派 worker。\n\
                 你自己就是后台任务时不会转后台，也可以 sleep 轮询，照常在这里等。\n\
                 命令要用密钥（发版、登录别的服务）时在 secrets 里写名字，值会放进这条命令的同名环境变量，\
                 命令里写 \"$名字\"；有哪些用 komo vault list 查。值在输出里会被遮掉，别去打印它，也别写进文件。"
                    .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "要执行的命令，交给 bash -c（没有 bash 的机器上是 /bin/sh -c）" },
                    "cwd": { "type": "string", "description": "工作目录；相对路径按会话工作目录解析" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "时限，秒，按预计时长给足；省略 = 120，上限是 [execution] call_timeout_secs。到点终止进程组（转到后台之后同样从调用开始算）" },
                    "secrets": { "type": "array", "items": { "type": "string" }, "description": "这条命令要用的保险库密钥的名字，如 [\"GITHUB_TOKEN\"]" }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let args: BashArgs = parse_args(args, "bash")?;
        if ctx.look_around
            && (!args.secrets.is_empty() || check_look_around_command(&args.command).is_err())
        {
            return Err(ToolError::Failed {
                message: LOOK_AROUND_REFUSAL.into(),
            });
        }
        if ctx.conversation
            && let Some(sleep) = long_sleep(&args.command)
        {
            return Err(ToolError::Failed {
                message: format!(
                    "对话会话里不在 bash 里 sleep 等（命令里有 `{sleep}`）。等一个状态（流水线、工单、\
                     部署进度）就用 komo automation create --every 5m --precheck '<命令>' --once 登记条件等待；登记完这一轮先\
                     回复用户。短于 10 秒的 sleep（等服务起来之类）可以留在 bash 里。"
                ),
            });
        }
        plan_for_call(&args, ctx)
    }

    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
        sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        let plan = &plan;
        let args: BashArgs = parse_args(plan.args.clone(), "bash")?;
        let cwd: PathBuf = plan.cwd.clone().unwrap_or_else(|| ctx.cwd.clone());
        let timeout = args
            .timeout_secs
            .map_or(self.default_timeout, Duration::from_secs)
            .min(ctx.call_timeout);

        let secrets = self.secrets(ctx, &args.secrets).await?;
        let roots = writable_roots(ctx);
        let ro_roots = read_only_roots(ctx);
        let jail = self.jail(ctx, &cwd)?;
        let (program, child_args) = match &jail {
            Some(jail) => {
                // 截断的输出给的是绝对路径，沙箱里也要读得到；只挂这个会话自己的。
                let mounts = &ctx.mounts;
                let own = mounts.session_root.iter();
                let own = own.flat_map(|root| [root.join("tool-output"), root.join("artifacts")]);
                let read_only: Vec<PathBuf> =
                    own.chain(mounts.skill_dirs.iter().cloned()).collect();
                let writable = ctx.sandbox != SandboxMode::ReadOnly;
                jail.shell(&cwd, &self.shell, &args.command, &read_only, writable)
            }
            None => self
                .sandbox
                .as_ref()
                .and_then(|sandbox| {
                    sandbox.wrap(ctx.sandbox, &roots, &ro_roots, &self.shell, &args.command)
                })
                .unwrap_or_else(|| (self.shell.clone(), vec!["-c".into(), args.command.clone()])),
        };
        let spec = ChildSpec {
            program,
            args: child_args,
            cwd: cwd.clone(),
            env: jail
                .as_ref()
                .map_or_else(|| self.environment(ctx), Jail::env),
            secrets,
            masker: self.masker(),
            timeout,
            output_limit: self.output_limit,
            register: self.register.clone(),
            label: format!("bash · run {} · call {}", ctx.run, ctx.call),
        };

        // 转后台要有接手方，而且得比时限早到点——否则命令先超时，没有"转"的余地。
        let detach_after = ctx.detach_after.filter(|after| {
            *after < timeout
                && self
                    .detach
                    .as_ref()
                    .is_some_and(|slot| slot.get().is_some())
        });
        let started = std::time::Instant::now();
        let driven = run_child_detachable(
            spec,
            sink,
            &ctx.cancel,
            detach_after,
            Some((&ctx.interjected, INTERJECT_GRACE)),
        )
        .await
        .map_err(|error| match error {
            ProcessError::Spawn(message) => ToolError::Failed {
                message: format!("起不来：{message}"),
            },
            ProcessError::Io(message) | ProcessError::Sink(message) => {
                ToolError::Failed { message }
            }
        })?;
        let outcome = match driven {
            Driven::Done(outcome) => outcome,
            Driven::Detached(live) => {
                let (stdout_bytes, stderr_bytes, stdout_excerpt, stderr_excerpt) = live.so_far();
                let detacher = self
                    .detach
                    .as_ref()
                    .and_then(|slot| slot.get())
                    .expect("detach_after 只在有接手方时给");
                let handle = detacher
                    .adopt(DetachedCall {
                        attempt: sink.attempt().clone(),
                        command: args.command.clone(),
                        cwd: cwd.clone(),
                        live: *live,
                    })
                    .await
                    .map_err(|message| ToolError::Failed {
                        message: format!("转后台没成功，命令已终止：{message}"),
                    })?;
                let elapsed = started.elapsed();
                // 没到阈值就交出去的，只能是插话。
                let why = if detach_after.is_some_and(|after| elapsed < after) {
                    "用户插话了"
                } else {
                    "[execution] detach_after_secs"
                };
                let elapsed = elapsed.as_secs();
                let stderr_tail = tail_lines(&stderr_excerpt, 20);
                let stderr_part = if stderr_tail.is_empty() {
                    String::new()
                } else {
                    format!("\n[stderr]\n{stderr_tail}")
                };
                let preview = format!(
                    "已转后台 #{short}：命令跑了 {elapsed} 秒还没完（{why}），\
                     仍在运行；结束时退出码和输出尾部会作为一条消息交回这个会话，要停用 \
                     komo bg stop {short}。先回复用户、结束这一轮，别 sleep 等它，也别再发命令去查。\n\
                     到现在的输出（stdout={stdout_bytes}B stderr={stderr_bytes}B，只列末尾）：\n{}{stderr_part}",
                    tail_lines(&stdout_excerpt, 40),
                    short = handle.short_id,
                );
                let result = BashResult {
                    command: args.command,
                    cwd: cwd.display().to_string(),
                    exit_code: None,
                    timed_out: false,
                    output_truncated: false,
                    stdout_bytes,
                    stderr_bytes,
                    stdout_excerpt,
                    stderr_excerpt,
                    detached: Some(handle.id),
                    detached_short: Some(handle.short_id.clone()),
                };
                return Ok(ToolOutput {
                    status: ToolResultStatus::Completed,
                    result: serde_json::to_value(&result).map_err(|error| ToolError::Failed {
                        message: error.to_string(),
                    })?,
                    exit_code: None,
                    artifacts: vec![],
                    images: vec![],
                    preview: Some(preview),
                });
            }
        };

        if outcome.cancelled {
            return Err(ToolError::Cancelled);
        }

        // 超时**不是一句光秃秃的"超时"**：到点前打印的输出照样交回（与 `rg` 同一条，§4）。
        // 轮询循环跑满时限时，模型要看得到最后一次查到的进度，才知道接着等还是换个做法；
        // 只给一句"超时：600s"，它只能把同一个循环从头再跑一遍。状态是失败——命令没跑完。
        let result = BashResult {
            command: args.command,
            cwd: cwd.display().to_string(),
            exit_code: outcome.exit_code,
            timed_out: outcome.timed_out,
            output_truncated: outcome.truncated,
            stdout_bytes: outcome.stdout_bytes,
            stderr_bytes: outcome.stderr_bytes,
            stdout_excerpt: outcome.stdout_excerpt,
            stderr_excerpt: outcome.stderr_excerpt,
            detached: None,
            detached_short: None,
        };
        // 非零退出码是**结果**，不是工具失败：模型看得到退出码才改得动命令（§6）。
        let status = if outcome.exit_code == Some(0) && !outcome.timed_out {
            ToolResultStatus::Completed
        } else {
            ToolResultStatus::Failed
        };
        let head = if outcome.timed_out {
            format!(
                "timeout={}s（进程组已终止，下面是到点前的输出）",
                timeout.as_secs()
            )
        } else {
            format!(
                "exit={}",
                result
                    .exit_code
                    .map_or_else(|| "?".to_string(), |code| code.to_string())
            )
        };
        let preview = format!(
            "{head} stdout={}B stderr={}B{}\n{}{}",
            result.stdout_bytes,
            result.stderr_bytes,
            if result.output_truncated {
                "（输出已截断）"
            } else {
                ""
            },
            result.stdout_excerpt,
            result.stderr_excerpt
        );
        Ok(ToolOutput {
            status,
            result: serde_json::to_value(&result).map_err(|error| ToolError::Failed {
                message: error.to_string(),
            })?,
            exit_code: result.exit_code,
            artifacts: vec![],
            images: vec![],
            preview: Some(preview),
        })
    }

    // `replay` 用默认的 unsafe：任意命令重启后不重跑（§8.6）。
}

impl BashTool {
    fn environment(&self, ctx: &ToolContext) -> BTreeMap<String, String> {
        let mut env = base_environment();
        if let Some(home) = &self.komo_home {
            env.insert("KOMO_HOME".into(), home.to_string_lossy().into_owned());
        }
        env.insert("KOMO_SESSION".into(), ctx.session.to_string());
        // `!` 没有输入 Run，沿用产物身份以保持 Gateway 子进程识别及拒绝无证据记忆的行为。
        // Agent 工具上下文必须提供 input_run；harness 缺少输入时在执行前报错。
        env.insert(
            "KOMO_RUN".into(),
            ctx.input_run.as_ref().unwrap_or(&ctx.run).to_string(),
        );
        // 这一次 shell 调用的身份：命令行的"同一条命令再来一遍"（`--again`）靠它与重试区分。
        env.insert("KOMO_CALL".into(), ctx.call.to_string());
        env
    }
}

/// 主动看看白名单校验（`docs/lean.md` §7.6、§7.8）：按 `;` `&&` `||` 切段逐段比对命令词，
/// 管道、`$(...)`、反引号、重定向、子 shell 一律拒绝。
pub fn check_look_around_command(command: &str) -> Result<(), &'static str> {
    let segments = split_look_around_segments(command)?;
    if segments.is_empty() {
        return Err("empty command");
    }
    for segment in segments {
        let words = tokenize_segment(&segment)?;
        if words.is_empty() || !is_look_around_whitelisted(&words) {
            return Err("command not in look-around whitelist");
        }
    }
    Ok(())
}

fn split_look_around_segments(command: &str) -> Result<Vec<String>, &'static str> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote = Quote::None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Quote::Single => {
                current.push(ch);
                if ch == '\'' {
                    quote = Quote::None;
                }
            }
            Quote::Double => {
                if ch == '\\' {
                    current.push(ch);
                    let Some(next) = chars.next() else {
                        return Err("unclosed escape");
                    };
                    current.push(next);
                } else if ch == '"' {
                    current.push(ch);
                    quote = Quote::None;
                } else if ch == '`' {
                    return Err("command substitution is disallowed");
                } else if ch == '$' && chars.peek() == Some(&'(') {
                    return Err("command substitution is disallowed");
                } else {
                    current.push(ch);
                }
            }
            Quote::None => match ch {
                '\\' => {
                    current.push(ch);
                    let Some(next) = chars.next() else {
                        return Err("unclosed escape");
                    };
                    current.push(next);
                }
                '\'' => {
                    current.push(ch);
                    quote = Quote::Single;
                }
                '"' => {
                    current.push(ch);
                    quote = Quote::Double;
                }
                '`' => return Err("command substitution is disallowed"),
                '$' if chars.peek() == Some(&'(') => {
                    return Err("command substitution is disallowed");
                }
                '<' | '>' => return Err("redirection is disallowed"),
                '(' | ')' | '{' | '}' => return Err("subshell or grouping is disallowed"),
                ';' | '\n' => {
                    if !current.trim().is_empty() {
                        segments.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
                '&' => {
                    if chars.peek() == Some(&'&') {
                        chars.next();
                        if !current.trim().is_empty() {
                            segments.push(std::mem::take(&mut current));
                        } else {
                            current.clear();
                        }
                    } else {
                        return Err("background operator is disallowed");
                    }
                }
                '|' => {
                    if chars.peek() == Some(&'|') {
                        chars.next();
                        if !current.trim().is_empty() {
                            segments.push(std::mem::take(&mut current));
                        } else {
                            current.clear();
                        }
                    } else {
                        return Err("pipe is disallowed");
                    }
                }
                _ => current.push(ch),
            },
        }
    }

    if quote != Quote::None {
        return Err("unclosed quote");
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    Ok(segments)
}

fn tokenize_segment(segment: &str) -> Result<Vec<String>, &'static str> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote = Quote::None;
    let mut chars = segment.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Quote::Single => {
                if ch == '\'' {
                    quote = Quote::None;
                } else {
                    word.push(ch);
                }
                in_word = true;
            }
            Quote::Double => {
                if ch == '\\' {
                    let Some(next) = chars.next() else {
                        return Err("unclosed escape");
                    };
                    word.push(next);
                } else if ch == '"' {
                    quote = Quote::None;
                } else {
                    word.push(ch);
                }
                in_word = true;
            }
            Quote::None => match ch {
                c if c.is_ascii_whitespace() => {
                    if in_word {
                        words.push(std::mem::take(&mut word));
                        in_word = false;
                    }
                }
                '\\' => {
                    let Some(next) = chars.next() else {
                        return Err("unclosed escape");
                    };
                    word.push(next);
                    in_word = true;
                }
                '\'' => {
                    quote = Quote::Single;
                    in_word = true;
                }
                '"' => {
                    quote = Quote::Double;
                    in_word = true;
                }
                _ => {
                    word.push(ch);
                    in_word = true;
                }
            },
        }
    }
    if quote != Quote::None {
        return Err("unclosed quote");
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

fn is_look_around_whitelisted(words: &[String]) -> bool {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    match w.as_slice() {
        ["komo", "item", "list" | "show", ..]
        | ["komo", "worker", "list" | "status", ..]
        | ["komo", "automation", "list" | "show", ..]
        | ["komo", "bg", "list", ..]
        | ["komo", "suggest", "add", ..]
        | ["git", "log" | "show" | "diff" | "status", ..]
        | ["gh", "pr", "view" | "list" | "checks" | "diff", ..]
        | ["gh", "issue" | "run", "view" | "list", ..] => true,
        _ => false,
    }
}

/// 交给子进程的明确环境：继承的那几个变量 + 非交互终端。不带会话与 Run。
pub fn base_environment() -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = INHERITED
        .iter()
        .filter_map(|name| {
            std::env::var(name)
                .ok()
                .map(|value| ((*name).to_string(), value))
        })
        .collect();
    env.entry("PATH".into())
        .or_insert_with(|| "/usr/local/bin:/usr/bin:/bin".into());
    // 非交互、无颜色：给管道读的输出不该带控制序列。
    env.insert("TERM".into(), "dumb".into());
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::detach::{Detached, Detacher};
    use crate::tools::process::process_group_alive;
    use crate::tools::process::{ChildOutcome, drive};
    use crate::tools::test_support::{context, context_with_cancel, writer};
    use komo_kernel::types::tool::CancelToken;

    fn shell_result(output: &ToolOutput) -> BashResult {
        serde_json::from_value(output.result.clone()).expect("bash 的结果")
    }

    #[tokio::test]
    async fn the_state_is_read_only_under_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir(home.join("sessions")).unwrap();
        for name in ["state.db", "state.db-log", "sessions/events.jsonl"] {
            std::fs::write(home.join(name), "keep").unwrap();
        }
        let tool = BashTool::new().protecting(vec![home.join("sessions"), home.join("state.db")]);
        if tool.sandbox.is_none() {
            eprintln!("这台机器上 bwrap 用不了，跳过");
            return;
        }
        let ctx = context(home);
        let mut sink = writer(&ctx);
        let command = "rm -f state.db-log; echo x > state.db; rm -rf sessions/*; echo ok > other";
        let plan = tool
            .prepare(serde_json::json!({ "command": command }), &ctx)
            .await
            .unwrap();
        tool.execute(plan, &ctx, &mut sink).await.unwrap();
        for name in ["state.db", "state.db-log", "sessions/events.jsonl"] {
            assert_eq!(
                std::fs::read_to_string(home.join(name)).unwrap(),
                "keep",
                "{name}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(home.join("other")).unwrap().trim(),
            "ok"
        );
    }

    /// 附录 C.3.3：子进程里的 `komo` 连的是装配时给的数据目录，不是继承来的环境，也不是 `~/.komo`。
    #[tokio::test]
    async fn the_child_gets_the_gateways_data_dir_as_komo_home() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let data_dir = dir.path().join("instance-b");
        let tool = BashTool::new().with_komo_home(data_dir.clone());
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "printf %s \"$KOMO_HOME\"" }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(
            shell_result(&output).stdout_excerpt,
            data_dir.to_string_lossy()
        );

        // 没装配时不带：不从 Gateway 自己的环境里继承一个可能不对的值。
        let bare = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = bare
            .prepare(
                serde_json::json!({ "command": "printf %s \"${KOMO_HOME-unset}\"" }),
                &ctx,
            )
            .await
            .unwrap();
        let output = bare.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(shell_result(&output).stdout_excerpt, "unset");
    }

    #[tokio::test]
    async fn commands_run_under_bash_when_there_is_one() {
        if !std::path::Path::new("/bin/bash").is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "[[ -n $BASH_VERSION ]] && echo bash" }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(shell_result(&output).stdout_excerpt.trim(), "bash");
    }

    #[tokio::test]
    async fn it_returns_the_exit_code_and_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(serde_json::json!({ "command": "echo hi" }), &ctx)
            .await
            .unwrap();
        assert_eq!(
            plan.operation,
            Operation::ShellCommand {
                command: "echo hi".into()
            }
        );
        assert_eq!(plan.recovery, RecoveryMode::NoSafeRecovery);
        assert_eq!(plan.versions.code, Some(ContentHash::of_str("echo hi")));

        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.exit_code, Some(0));
        assert_eq!(shell_result(&output).stdout_excerpt.trim(), "hi");
        assert!(sink.bytes_written() > 0, "输出流进了写入器");
    }

    #[tokio::test]
    async fn default_shell_output_is_not_cut_before_it_reaches_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let bytes = 8 * 1024 * 1024 + 1;
        let plan = tool
            .prepare(
                serde_json::json!({
                    "command": format!("yes x | head -c {bytes}")
                }),
                &ctx,
            )
            .await
            .unwrap();

        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(sink.bytes_written(), bytes);
        assert!(!shell_result(&output).output_truncated);
        let preview = output.preview.expect("有模型预览");
        assert!(preview.len() >= 50 * 1024, "投影前不能只剩旧的 7 KiB");
    }

    #[tokio::test]
    async fn a_non_zero_exit_is_a_result_the_model_can_read_not_a_tool_failure() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(serde_json::json!({ "command": "exit 3" }), &ctx)
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.status, ToolResultStatus::Failed);
        assert_eq!(output.exit_code, Some(3));
    }

    #[tokio::test]
    async fn the_command_runs_in_the_directory_the_plan_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(serde_json::json!({ "command": "pwd", "cwd": "sub" }), &ctx)
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert!(
            shell_result(&output).stdout_excerpt.trim().ends_with("sub"),
            "{:?}",
            shell_result(&output).stdout_excerpt
        );
    }

    #[tokio::test]
    async fn the_environment_is_an_explicit_set_not_whatever_the_gateway_had() {
        // SAFETY: 测试进程里设一个变量，紧接着读回来；没有别的线程依赖它。
        unsafe { std::env::set_var("KOMO_TEST_SECRET", "must-not-leak") };
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "echo \"[${KOMO_TEST_SECRET}]\"" }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(shell_result(&output).stdout_excerpt.trim(), "[]");
        unsafe { std::env::remove_var("KOMO_TEST_SECRET") };
    }

    #[tokio::test]
    async fn cancelling_stops_the_child_and_its_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let ctx = context_with_cancel(dir.path(), cancel.clone());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let pid_file = dir.path().join("pgid");
        let plan = tool
            .prepare(
                serde_json::json!({
                    "command": format!("echo $$ > {}; sleep 30 & wait", pid_file.display())
                }),
                &ctx,
            )
            .await
            .unwrap();

        // 等子进程写下 pid 再取消：固定睡一段的话，负载下取消会赶在 `echo $$` 之前。
        let stopper = cancel.clone();
        let written = pid_file.clone();
        tokio::spawn(async move {
            while !std::fs::read_to_string(&written).is_ok_and(|text| text.ends_with('\n')) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            stopper.cancel();
        });
        let error = tool.execute(plan, &ctx, &mut sink).await.unwrap_err();
        assert!(matches!(error, ToolError::Cancelled), "{error:?}");

        let pgid: u32 = std::fs::read_to_string(&pid_file)
            .expect("子进程写下了自己的 pid")
            .trim()
            .parse()
            .unwrap();
        // 进程组是自己的（process_group(0)），所以 pid 就是 pgid。
        for _ in 0..50 {
            if !process_group_alive(pgid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("进程组 {pgid} 还活着——取消没有回收它");
    }

    #[tokio::test]
    async fn a_timeout_hands_back_what_was_printed_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({
                    "command": "echo 'poll 1: 3/23 layers'; sleep 30",
                    "timeout_secs": 1
                }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.status, ToolResultStatus::Failed);
        assert_eq!(output.result["timed_out"], true);
        let preview = output.preview.unwrap();
        assert!(preview.starts_with("timeout=1s"), "{preview}");
        assert!(
            preview.contains("poll 1: 3/23 layers"),
            "到点前打印的进度要交回模型：{preview}"
        );
    }

    /// 模型要的时限比活动执行时限长：收紧到上限，由 shell 自己杀进程报超时——否则执行器
    /// 先到点，一条跑了一半的命令就只能报"结果不明"。
    #[tokio::test]
    async fn a_requested_timeout_beyond_the_call_limit_is_clamped_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.call_timeout = Duration::from_secs(1);
        let tool = BashTool::new();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "sleep 30", "timeout_secs": 1800 }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.result["timed_out"], true);
        assert!(
            output.preview.unwrap().starts_with("timeout=1s"),
            "收紧到活动执行时限 1s"
        );
    }

    #[tokio::test]
    async fn an_empty_command_is_refused_at_prepare_time() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let error = tool
            .prepare(serde_json::json!({ "command": "   " }), &ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidArguments { .. }),
            "{error:?}"
        );
    }

    /// 对话会话里 10 秒以上的字面量 sleep 在 prepare 就被拒，提示用 automation；短 sleep、
    /// 非字面量放行；任务会话与 Cron 的 Run（`conversation = false`）照常能 sleep。
    #[tokio::test]
    async fn a_long_sleep_is_refused_in_a_conversation_only() {
        let dir = tempfile::tempdir().unwrap();
        let tool = BashTool::new();
        let mut conversation = context(dir.path());
        conversation.conversation = true;
        let elsewhere = context(dir.path());

        for command in [
            "for i in $(seq 1 30); do glab ci status; sleep 20; done",
            "sleep 1m",
        ] {
            let error = tool
                .prepare(serde_json::json!({ "command": command }), &conversation)
                .await
                .unwrap_err();
            assert!(
                matches!(&error, ToolError::Failed { message } if message.contains("automation")),
                "{command}: {error:?}"
            );
            tool.prepare(serde_json::json!({ "command": command }), &elsewhere)
                .await
                .expect("任务会话 / Cron 里放行");
        }
        for command in ["sleep 2 && curl localhost:8080", "sleep $N"] {
            tool.prepare(serde_json::json!({ "command": command }), &conversation)
                .await
                .unwrap_or_else(|error| panic!("{command}: {error:?}"));
        }
    }

    /// 接手方：把活子进程交给自己的任务跑到底，结果从 channel 出来。
    struct Adopter {
        done: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<ChildOutcome>>>,
        stopped: CancelToken,
    }

    #[async_trait]
    impl Detacher for Adopter {
        async fn adopt(&self, call: DetachedCall) -> Result<Detached, String> {
            let tx = self.done.lock().unwrap().take().expect("只接一次");
            let cancel = self.stopped.clone();
            let attempt = call.attempt.clone();
            tokio::spawn(async move {
                let mut sink = komo_kernel::test_support::MemOutputWriter::new(attempt);
                if let Ok(Driven::Done(outcome)) =
                    drive(call.live, &mut sink, &cancel, None, None).await
                {
                    let _ = tx.send(outcome);
                }
            });
            Ok(Detached {
                id: "0199-abcd".into(),
                short_id: "abcd".into(),
            })
        }
    }

    fn adopting() -> (
        BashTool,
        tokio::sync::oneshot::Receiver<ChildOutcome>,
        CancelToken,
    ) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let stopped = CancelToken::new();
        let slot = Arc::new(DetachSlot::default());
        slot.set(Arc::new(Adopter {
            done: std::sync::Mutex::new(Some(tx)),
            stopped: stopped.clone(),
        }));
        (BashTool::new().detaching(slot), rx, stopped)
    }

    const SECRET: &str = "fake-secret-0123456789";

    /// 只认 `TOKEN` 的保险库。
    struct OneSecret;

    #[async_trait]
    impl SecretSource for OneSecret {
        async fn reveal(&self, _: &ToolContext, names: &[String]) -> Result<SecretEnv, String> {
            match names.iter().find(|name| *name != "TOKEN") {
                Some(name) => Err(format!("没有 {name}")),
                None => Ok(SecretEnv::new([("TOKEN".to_owned(), SECRET.to_owned())])),
            }
        }

        fn masker(&self) -> Arc<Masker> {
            Arc::new(Masker::new(&[("TOKEN".to_owned(), SECRET.to_owned())]))
        }
    }

    async fn run_with_vault(
        args: serde_json::Value,
    ) -> (ExecutionPlan, Result<ToolOutput, ToolError>, String) {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new().with_vault(Arc::new(OneSecret));
        let mut sink = writer(&ctx);
        let plan = tool.prepare(args, &ctx).await.unwrap();
        let result = tool.execute(plan.clone(), &ctx, &mut sink).await;
        let stored = String::from_utf8(sink.stdout).unwrap();
        (plan, result, stored)
    }

    /// 命令真的拿到了值，而落盘的、交给模型的、计划里的都没有它，哪怕它分两次打印出来。
    #[tokio::test]
    async fn a_named_secret_reaches_the_command_but_not_its_output_or_plan() {
        let (plan, result, stored) = run_with_vault(serde_json::json!({
            "command": "echo ${#TOKEN}; printf %s \"${TOKEN%6789}\"; sleep 0.3; echo 6789; echo \"$TOKEN\" >&2",
            "secrets": ["TOKEN"],
        }))
        .await;
        let output = result.unwrap();
        assert_eq!(
            shell_result(&output).stdout_excerpt,
            format!("{}\n［TOKEN 已遮掉］\n", SECRET.len())
        );
        for text in [
            serde_json::to_string(&plan).unwrap(),
            serde_json::to_string(&output).unwrap(),
            stored,
        ] {
            assert!(!text.contains("fake-secret"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_command_that_does_not_name_a_secret_does_not_get_it() {
        let (_, result, _) =
            run_with_vault(serde_json::json!({ "command": "echo [$TOKEN]" })).await;
        assert_eq!(shell_result(&result.unwrap()).stdout_excerpt, "[]\n");
        let (_, result, stored) = run_with_vault(
            serde_json::json!({ "command": "echo ran", "secrets": ["TOKEN", "OTHER"] }),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("OTHER"));
        assert_eq!(stored, "", "拿不到就不跑");
    }

    #[tokio::test]
    async fn output_after_detaching_is_masked_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.detach_after = Some(Duration::from_millis(400));
        let (tool, done, _) = adopting();
        let tool = tool.with_vault(Arc::new(OneSecret));
        let mut sink = writer(&ctx);
        // 转后台的那一刻，值刚好打印了一半。
        let command = "printf %s \"${TOKEN%6789}\"; sleep 1; echo 6789; echo \"$TOKEN\"";
        let args = serde_json::json!({ "command": command, "secrets": ["TOKEN"] });
        let plan = tool.prepare(args, &ctx).await.unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert!(shell_result(&output).detached.is_some());
        assert!(
            !serde_json::to_string(&output)
                .unwrap()
                .contains("fake-secret")
        );
        let outcome = done.await.unwrap();
        assert_eq!(
            outcome.stdout_excerpt,
            "［TOKEN 已遮掉］\n［TOKEN 已遮掉］\n"
        );
    }

    #[tokio::test]
    async fn looking_around_cannot_use_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.look_around = true;
        let tool = BashTool::new().with_vault(Arc::new(OneSecret));
        let ok = serde_json::json!({ "command": "git status" });
        tool.prepare(ok, &ctx).await.unwrap();
        let refused = serde_json::json!({ "command": "git status", "secrets": ["TOKEN"] });
        assert!(tool.prepare(refused, &ctx).await.is_err());
    }

    /// 跑过阈值：这次调用立刻带着「已转后台」收尾（不等命令），进程接着在接手方手里跑完，
    /// 退出码与转后台前后的输出都拿得到。
    #[tokio::test]
    async fn a_command_past_the_threshold_returns_detached_while_it_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.detach_after = Some(Duration::from_secs(1));
        let (tool, done, _) = adopting();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "echo before; sleep 3; echo after; exit 5" }),
                &ctx,
            )
            .await
            .unwrap();

        let started = std::time::Instant::now();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "没等命令跑完"
        );
        assert_eq!(output.status, ToolResultStatus::Completed);
        assert_eq!(output.exit_code, None);
        assert_eq!(output.result["detached"], "0199-abcd");
        let preview = output.preview.unwrap();
        assert!(preview.starts_with("已转后台 #abcd"), "{preview}");
        assert!(preview.contains("komo bg stop abcd"), "{preview}");
        assert!(preview.contains("before"), "{preview}");

        let outcome = done.await.expect("接手方跑完了它");
        assert_eq!(outcome.exit_code, Some(5));
        assert!(outcome.stdout_excerpt.contains("before"));
        assert!(outcome.stdout_excerpt.contains("after"));
    }

    /// 用户插话：跑满宽限就转后台，不等阈值；回执说清是插话，信号被这一次用掉。
    #[tokio::test]
    async fn an_interjection_detaches_a_long_command_before_the_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.detach_after = Some(Duration::from_secs(60));
        ctx.interjected.raise();
        let (tool, done, _) = adopting();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "echo before; sleep 8; echo after" }),
                &ctx,
            )
            .await
            .unwrap();

        let started = std::time::Instant::now();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed >= INTERJECT_GRACE, "宽限内不转：{elapsed:?}");
        assert!(elapsed < Duration::from_secs(6), "没等阈值：{elapsed:?}");
        assert_eq!(output.result["detached"], "0199-abcd");
        let preview = output.preview.unwrap();
        assert!(preview.contains("用户插话了"), "{preview}");
        assert!(!ctx.interjected.is_raised(), "一次插话只换一次转后台");

        let outcome = done.await.expect("接手方跑完了它");
        assert!(outcome.stdout_excerpt.contains("after"));
    }

    /// 宽限内跑完的命令照常收尾；没给阈值（不转后台的会话）插话也不转。信号都还留着。
    #[tokio::test]
    async fn an_interjection_leaves_short_commands_and_undetachable_calls_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.interjected.raise();
        for detach_after in [Some(Duration::from_secs(60)), None] {
            ctx.detach_after = detach_after;
            let (tool, _done, _) = adopting();
            let mut sink = writer(&ctx);
            let command = if detach_after.is_some() {
                "sleep 1; echo ok"
            } else {
                "sleep 4; echo ok"
            };
            let plan = tool
                .prepare(serde_json::json!({ "command": command }), &ctx)
                .await
                .unwrap();
            let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
            assert_eq!(output.exit_code, Some(0), "{detach_after:?}");
            assert!(output.result.get("detached").is_none(), "{detach_after:?}");
            assert!(ctx.interjected.is_raised());
        }
    }

    /// 超时从调用开始算：转后台之后到点，接手方那边看到的是超时、进程组被终止。
    #[tokio::test]
    async fn the_timeout_counts_from_the_start_of_the_call_not_from_the_detach() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.detach_after = Some(Duration::from_secs(1));
        let (tool, done, _) = adopting();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({ "command": "sleep 30", "timeout_secs": 2 }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert!(output.result["detached"].is_string());
        let started = std::time::Instant::now();
        let outcome = done.await.unwrap();
        assert!(outcome.timed_out, "{outcome:?}");
        assert!(
            started.elapsed() < Duration::from_millis(1800),
            "{:?}",
            started.elapsed()
        );
    }

    /// 没有接手方、没给阈值、阈值不早于时限：都不转，照旧在这里等。
    #[tokio::test]
    async fn without_a_detacher_or_a_threshold_it_waits_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let mut sink = writer(&ctx);
        // 阈值给了但没有接手方。
        ctx.detach_after = Some(Duration::from_millis(200));
        let bare = BashTool::new();
        let plan = bare
            .prepare(serde_json::json!({ "command": "sleep 1; echo ok" }), &ctx)
            .await
            .unwrap();
        let output = bare.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.exit_code, Some(0));

        // 有接手方但这次调用没有阈值（任务会话、Cron、0）。
        ctx.detach_after = None;
        let (tool, _done, _) = adopting();
        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(serde_json::json!({ "command": "sleep 1; echo ok" }), &ctx)
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(output.exit_code, Some(0));
        assert!(output.result.get("detached").is_none());
    }

    #[tokio::test]
    async fn an_arbitrary_command_is_never_replayed_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new();
        let plan = tool
            .prepare(serde_json::json!({ "command": "deploy.sh" }), &ctx)
            .await
            .unwrap();
        assert_eq!(plan.recovery.replay(), Replay::Unsafe);
        assert_eq!(tool.replay(), Replay::Unsafe);
    }

    #[test]
    fn bwrap_args_match_each_sandbox_mode() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let missing = dir.path().join("missing");
        let protected = dir.path().join("sessions");
        let ssh = dir.path().join("ssh");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&protected).unwrap();
        std::fs::create_dir_all(&ssh).unwrap();

        let ws_s = ws.display().to_string();
        let prot_s = protected.display().to_string();
        let ssh_s = ssh.display().to_string();

        assert_eq!(
            bwrap_args(
                SandboxMode::Full,
                &[],
                &[ws.clone()],
                &[],
                None,
                "/bin/bash",
                "ls"
            ),
            None
        );

        let bot = dir.path().join("bot");
        std::fs::create_dir_all(&bot).unwrap();
        let bot_s = bot.display().to_string();

        let full = bwrap_args(
            SandboxMode::Full,
            std::slice::from_ref(&protected),
            std::slice::from_ref(&ws),
            std::slice::from_ref(&bot),
            Some(&ssh),
            "/bin/bash",
            "ls",
        )
        .unwrap();
        assert_eq!(
            full,
            vec![
                "--dev-bind",
                "/",
                "/",
                "--ro-bind",
                &prot_s,
                &prot_s,
                "--ro-bind",
                &bot_s,
                &bot_s,
                "--die-with-parent",
                "--",
                "/bin/bash",
                "-c",
                "ls",
            ]
        );

        let workspace_write = bwrap_args(
            SandboxMode::WorkspaceWrite,
            std::slice::from_ref(&protected),
            &[
                ws.clone(),
                missing,
                PathBuf::from("/"),
                PathBuf::from("/tmp"),
            ],
            &[],
            Some(&ssh),
            "/bin/bash",
            "ls",
        )
        .unwrap();
        assert_eq!(
            workspace_write,
            vec![
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--bind",
                &ws_s,
                &ws_s,
                "--ro-bind",
                &prot_s,
                &prot_s,
                "--tmpfs",
                &ssh_s,
                "--die-with-parent",
                "--",
                "/bin/bash",
                "-c",
                "ls",
            ]
        );

        let workspace_write_no_ssh = bwrap_args(
            SandboxMode::WorkspaceWrite,
            std::slice::from_ref(&protected),
            std::slice::from_ref(&ws),
            &[],
            None,
            "/bin/bash",
            "ls",
        )
        .unwrap();
        assert_eq!(
            workspace_write_no_ssh,
            vec![
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--bind",
                &ws_s,
                &ws_s,
                "--ro-bind",
                &prot_s,
                &prot_s,
                "--die-with-parent",
                "--",
                "/bin/bash",
                "-c",
                "ls",
            ]
        );

        let read_only = bwrap_args(
            SandboxMode::ReadOnly,
            std::slice::from_ref(&protected),
            std::slice::from_ref(&ws),
            &[],
            Some(&ssh),
            "/bin/bash",
            "ls",
        )
        .unwrap();
        let mut expected_ro = vec![
            "--ro-bind".to_string(),
            "/".into(),
            "/".into(),
            "--dev".into(),
            "/dev".into(),
            "--tmpfs".into(),
            "/tmp".into(),
        ];
        if ws.starts_with("/tmp") {
            expected_ro.extend(["--ro-bind".into(), ws_s.clone(), ws_s.clone()]);
        }
        expected_ro.extend([
            "--ro-bind".into(),
            prot_s.clone(),
            prot_s.clone(),
            "--die-with-parent".into(),
            "--".into(),
            "/bin/bash".into(),
            "-c".into(),
            "ls".into(),
        ]);
        assert_eq!(read_only, expected_ro);
        assert!(!read_only.iter().any(|arg| arg == "--bind"));
    }

    #[tokio::test]
    async fn base_environment_and_shell_child_never_receive_gateway_tokens() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let secrets = [
            ("OPENAI_API_KEY", "sk-openai-secret"),
            ("ANTHROPIC_API_KEY", "sk-ant-secret"),
            ("KOMO_LLM_API_KEY", "sk-komo-secret"),
            ("KOMO_OIDC_CLIENT_SECRET", "oidc-secret"),
            ("KOMO_TELEGRAM_BOT_TOKEN", "tg-bot-secret"),
            ("GITHUB_TOKEN", "ghp-secret"),
        ];

        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = BashTool::new().with_komo_home(dir.path().to_path_buf());

        let (base, child_env) = {
            let _guard = ENV_LOCK.lock().unwrap();
            let saved: Vec<(&str, Option<String>)> = secrets
                .iter()
                .map(|(k, _)| (*k, std::env::var(k).ok()))
                .collect();
            for (k, v) in secrets {
                unsafe { std::env::set_var(k, v) };
            }
            let base = base_environment();
            let child_env = tool.environment(&ctx);
            for (k, prev) in saved {
                match prev {
                    Some(val) => unsafe { std::env::set_var(k, val) },
                    None => unsafe { std::env::remove_var(k) },
                }
            }
            (base, child_env)
        };

        for (key, _) in secrets {
            assert!(!base.contains_key(key), "base_environment leaked {key}");
            assert!(!child_env.contains_key(key), "child env leaked {key}");
        }
        assert_eq!(base.get("TERM").map(String::as_str), Some("dumb"));
        assert!(base.contains_key("PATH"));
        for key in base.keys() {
            assert!(
                key == "TERM" || INHERITED.contains(&key.as_str()),
                "unexpected key in base_environment: {key}"
            );
        }

        let mut sink = writer(&ctx);
        let plan = tool
            .prepare(
                serde_json::json!({
                    "command": "printf '%s|%s|%s' \"${OPENAI_API_KEY-}\" \"${KOMO_LLM_API_KEY-}\" \"${GITHUB_TOKEN-}\""
                }),
                &ctx,
            )
            .await
            .unwrap();
        let output = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(shell_result(&output).stdout_excerpt, "||");
    }

    #[tokio::test]
    async fn workspace_write_and_read_only_modes_enforce_bwrap_rules_when_available() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ws = home.join("ws");
        let sessions = home.join("sessions");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("events.jsonl"), "keep").unwrap();
        std::fs::write(ws.join("existing.txt"), "hello").unwrap();

        let tool = BashTool::new().protecting(vec![sessions.clone()]);
        if tool.sandbox.is_none() {
            eprintln!("这台机器上 bwrap 用不了，跳过");
            return;
        }

        // workspace-write: 工作目录与 /tmp 可写，受保护路径与系统根不可写
        let mut ctx = context(&ws);
        ctx.sandbox = SandboxMode::WorkspaceWrite;
        let mut sink = writer(&ctx);
        let cmd = "echo ok > out.txt && echo tmp > /tmp/komo-ws-test && \
                   ! (echo x > ../sessions/events.jsonl 2>/dev/null) && \
                   ! (echo x > /komo-ro-probe 2>/dev/null)";
        let plan = tool
            .prepare(serde_json::json!({ "command": cmd }), &ctx)
            .await
            .unwrap();
        let out = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(out.exit_code, Some(0), "{:?}", shell_result(&out));
        assert_eq!(
            std::fs::read_to_string(ws.join("out.txt")).unwrap().trim(),
            "ok"
        );
        assert_eq!(
            std::fs::read_to_string(sessions.join("events.jsonl")).unwrap(),
            "keep"
        );

        // read-only: 只有 /tmp 可写，工作目录不可写
        ctx.sandbox = SandboxMode::ReadOnly;
        let mut sink = writer(&ctx);
        let cmd = "echo tmp > /tmp/komo-ro-test && \
                   [ \"$(cat existing.txt)\" = hello ] && \
                   ! (echo fail > denied.txt 2>/dev/null)";
        let plan = tool
            .prepare(serde_json::json!({ "command": cmd }), &ctx)
            .await
            .unwrap();
        let out = tool.execute(plan, &ctx, &mut sink).await.unwrap();
        assert_eq!(out.exit_code, Some(0), "{:?}", shell_result(&out));
        assert!(!ws.join("denied.txt").exists());
    }

    /// 三档的可写路径逐档核对（`docs/lean.md` §2.3）：full 整棵树可写、只有受保护路径只读；
    /// workspace-write 工作目录可写、同级的别的目录与受保护路径不可写、`~/.ssh` 被盖成空；
    /// read-only 受保护路径与工作目录不可写、`/tmp` 可写。
    #[tokio::test]
    async fn each_sandbox_mode_has_exactly_its_own_writable_paths_when_bwrap_is_available() {
        static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (ws, sibling, sessions, ssh_home) = (
            root.join("ws"),
            root.join("sibling"),
            root.join("sessions"),
            root.join("home"),
        );
        for path in [&ws, &sibling, &sessions, &ssh_home.join(".ssh")] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(sessions.join("durable.db"), "keep").unwrap();
        std::fs::write(ssh_home.join(".ssh/id_ed25519"), "SECRET").unwrap();

        let tool = BashTool::new().protecting(vec![sessions.clone()]);
        if tool.sandbox.is_none() {
            eprintln!("这台机器上 bwrap 用不了，跳过");
            return;
        }
        let run = |mode: SandboxMode, command: String| {
            let (tool, ws) = (&tool, ws.clone());
            async move {
                let mut ctx = context(&ws);
                ctx.sandbox = mode;
                let mut sink = writer(&ctx);
                let plan = tool
                    .prepare(serde_json::json!({ "command": command }), &ctx)
                    .await
                    .unwrap();
                tool.execute(plan, &ctx, &mut sink).await.unwrap()
            }
        };
        let can_write = |path: &Path| format!("(echo x > {} 2>/dev/null)", path.display());
        let cannot_write = |path: &Path| format!("! {}", can_write(path));

        // full：别的目录可写；受保护的只读。
        let out = run(
            SandboxMode::Full,
            format!(
                "{} && {} && {}",
                can_write(&sibling.join("f")),
                can_write(&ws.join("f")),
                cannot_write(&sessions.join("durable.db"))
            ),
        )
        .await;
        assert_eq!(out.exit_code, Some(0), "{:?}", shell_result(&out));

        // workspace-write：工作目录与 /tmp 可写；同级目录、受保护路径不可写；~/.ssh 是空的。
        let ssh_probe = ssh_home.join(".ssh/id_ed25519");
        let out = {
            let _guard = HOME_LOCK.lock().unwrap();
            let saved = std::env::var_os("HOME");
            unsafe { std::env::set_var("HOME", &ssh_home) };
            let out = run(
                SandboxMode::WorkspaceWrite,
                format!(
                    "{} && {} && {} && {} && [ ! -e {} ]",
                    can_write(&ws.join("f")),
                    can_write(Path::new("/tmp/komo-bwrap-ws")),
                    cannot_write(&sibling.join("g")),
                    cannot_write(&sessions.join("durable.db")),
                    ssh_probe.display()
                ),
            )
            .await;
            match saved {
                Some(value) => unsafe { std::env::set_var("HOME", value) },
                None => unsafe { std::env::remove_var("HOME") },
            }
            out
        };
        assert_eq!(out.exit_code, Some(0), "{:?}", shell_result(&out));
        assert!(ws.join("f").exists() && !sibling.join("g").exists());
        assert_eq!(
            std::fs::read_to_string(&ssh_probe).unwrap(),
            "SECRET",
            "盖掉 ~/.ssh 不动真文件"
        );

        // read-only：只有 /tmp 可写。
        let out = run(
            SandboxMode::ReadOnly,
            format!(
                "{} && {} && {} && {}",
                can_write(Path::new("/tmp/komo-bwrap-ro")),
                cannot_write(&ws.join("h")),
                cannot_write(&sibling.join("h")),
                cannot_write(&sessions.join("durable.db"))
            ),
        )
        .await;
        assert_eq!(out.exit_code, Some(0), "{:?}", shell_result(&out));
        assert!(!ws.join("h").exists());
        assert_eq!(
            std::fs::read_to_string(sessions.join("durable.db")).unwrap(),
            "keep"
        );
    }

    /// 可写根来自上下文里标了 `writable` 的根；只读的根（skill、会话输出）不进 bwrap 的可写绑定；
    /// 一个可写根都没有就退回工作目录。
    #[test]
    fn writable_roots_come_from_the_contexts_writable_roots_and_fall_back_to_the_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        let ws = ctx.cwd.clone();
        ctx.roots = vec![
            komo_kernel::types::tool::WorkspaceRoot {
                path: ws.clone(),
                writable: true,
                label: "workspace".into(),
            },
            komo_kernel::types::tool::WorkspaceRoot {
                path: PathBuf::from("/skills"),
                writable: false,
                label: "skill".into(),
            },
        ];
        assert_eq!(writable_roots(&ctx), vec![ws.clone()]);
        ctx.roots.clear();
        assert_eq!(writable_roots(&ctx), vec![ws]);
    }

    #[tokio::test]
    async fn look_around_whitelist_allows_read_only_chains_and_refuses_others() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path());
        ctx.look_around = true;
        let tool = BashTool::new();

        for allowed in [
            "komo item list",
            "komo item show i-1 && komo worker list; komo worker status #12 || komo bg list",
            "komo automation list && komo automation show a1",
            "git status && git log -n 5 && git show HEAD && git diff HEAD~1",
            "gh pr view 1 && gh pr list && gh pr checks 1 && gh pr diff 1",
            "gh issue list && gh issue view 2 && gh run list && gh run view 3",
            r#"komo suggest add --title "CI | failed" --why "check > 0" --ask "look at it""#,
        ] {
            let plan = tool
                .prepare(serde_json::json!({ "command": allowed }), &ctx)
                .await;
            assert!(plan.is_ok(), "should allow `{allowed}`: {plan:?}");
        }

        for rejected in [
            "ls -la",
            "cat .env",
            "rm -rf /tmp/x",
            "komo item add --title x --done-means y",
            "komo worker start --title x",
            "komo item list | grep foo",
            "git log $(pwd)",
            r#"echo "$(whoami)""#,
            "git status `pwd`",
            "git status > /tmp/out",
            "komo item list < /tmp/in",
            "git status &",
            "(git status)",
        ] {
            let err = tool
                .prepare(serde_json::json!({ "command": rejected }), &ctx)
                .await
                .unwrap_err();
            assert_eq!(
                err.to_string(),
                LOOK_AROUND_REFUSAL,
                "should reject `{rejected}`"
            );
        }
    }
}

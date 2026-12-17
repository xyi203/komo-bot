//! komo 二进制：clap 分发（docs/komo_bot.md §3 命令表、§13.4）。
//!
//! 这一层只做分发：`komo` / `komo web` 与操作子命令走 komo-client，
//! `komo gateway` 走 komo-gateway。**没有第二份业务逻辑**——每条命令要么打一个 HTTP
//! 接口，要么读一次配置文件。

mod bot_mail;
mod commands;
mod connect;
mod items;
mod login;
mod orchestrate;
mod telemetry;
mod update;

use std::path::Path;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "komo", version, about = "komo：个人 Agent 框架", long_about = None)]
struct Cli {
    /// 不带子命令时：确保本机 Gateway 就绪，再做 `komo web` 做的事（§3）。
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// codemode 的脚本 worker：Gateway 为每次 codemode 调用起一个，stdio 上说行 JSON
    /// （`docs/codemode.md` §3）。不给人用，不进 `--help`。
    #[command(name = "__codemode-worker", hide = true)]
    CodemodeWorker,
    /// 在浏览器里打开网页版：连本机 Gateway 时打开一条已登录的一次性链接（两分钟内有效，不需要
    /// `[auth.oidc]`）；连远程 Gateway 时打开它的地址，没登录时网页会跳去 OIDC 登录（`docs/clients.md` §9）。
    Web {
        /// 只打印链接，不打开浏览器。
        #[arg(long)]
        no_open: bool,
    },
    /// 登录远程 Gateway：跳浏览器走 OIDC，换一个设备令牌存在数据目录的 `remote.json`；之后的命令连它。
    ///
    /// 机器上连本机 Gateway 不需要登录（本机令牌）。
    Login {
        /// 远程 Gateway 的根地址，如 `https://komo.example.com`。
        url: String,
        /// 在设备清单里显示的名字。
        #[arg(long)]
        name: Option<String>,
        /// 只打印登录链接，不打开浏览器。
        #[arg(long)]
        no_open: bool,
    },
    /// 退出远程 Gateway：吊销设备令牌并删掉 `remote.json`，命令回到连本机。
    Logout,
    /// 会话列表与状态。
    Session {
        #[command(subcommand)]
        action: SessionCommand,
    },
    /// 查看或取消运行。
    Run {
        #[command(subcommand)]
        action: RunCommand,
    },
    /// 启动后台 Gateway，等待就绪后返回；子命令管理后台进程（§3）。
    Gateway {
        /// 前台运行 Gateway，供服务管理器及调试使用。
        #[arg(long)]
        foreground: bool,
        #[command(subcommand)]
        action: Option<GatewayCommand>,
    },
    /// 待处理清单与答复：结果不明、阻塞两类一张表，一次答一条（§7.5）。
    ///
    /// 等价于聊天里的 `/pending` 与 `/answer`（§11.3）。
    Intervention {
        #[command(subcommand)]
        action: InterventionCommand,
    },
    /// automation：什么时候自动醒来——一次性（--after / --at）与重复（--every / --cron）（docs/lean.md §2.2）。
    Automation {
        #[command(subcommand)]
        action: orchestrate::AutomationCommand,
    },
    /// 主动看看（Look around）配置：开关、频率、仅工作日、关注点（docs/lean.md §7.8）。
    LookAround {
        #[command(subcommand)]
        action: orchestrate::LookAroundCommand,
    },
    /// 主动看看的建议：提出、查看、采纳、忽略（docs/lean.md §7.8）。
    Suggest {
        #[command(subcommand)]
        action: orchestrate::SuggestCommand,
    },
    /// 监听（`monitor` 工具挂的、转后台的 bash，docs/monitor.md）：清单与停下。
    Monitor {
        #[command(subcommand)]
        action: MonitorCommand,
    },
    /// 和别的 bot 来往：send 发 question / handoff / status，reply 答复，inbox 看往来，list 看有哪些 bot（docs/redesign-bots.md §3）。
    Bot {
        #[command(subcommand)]
        action: bot_mail::BotCommand,
    },
    /// worker：模型派出去做事的后台会话——派、追问、看进度、停（docs/lean.md §2.2）。
    #[command(alias = "task")]
    Worker {
        #[command(subcommand)]
        action: orchestrate::WorkerCommand,
    },
    /// 看和精简你自己的上下文：show 列条目，drop 删，replace 换成摘要（docs/lean.md §2.2、§4.7）。
    Context {
        #[command(subcommand)]
        action: orchestrate::ContextCommand,
    },
    /// bot 的记忆：MEMORY.md 与主题文档的增改读（add / replace / forget / read / write），以及 Hindsight 的召回、记下、翻看、迁移。
    Memory {
        #[command(subcommand)]
        action: MemoryCommand,
    },
    /// bot 的身份说明 SOUL.md。
    Soul {
        #[command(subcommand)]
        action: SoulCommand,
    },
    /// MEMORY.md 的每日整理（Tidy-up，docs/lean.md §7.9）：默认开，列在 `komo automation list` 里。
    TidyUp {
        #[command(subcommand)]
        action: TidyUpCommand,
    },
    /// Item（原目标）：有结果、会结束的事；下一步、等待、搁置、完成 / 放弃（docs/goals.md §4）。
    /// 什么时候自动醒来归 `komo automation`。
    #[command(alias = "goal")]
    Item {
        #[command(subcommand)]
        action: items::GoalCommand,
    },
    /// 在数据目录生成一份带注释的最小 config.toml 与 .env 模板；已有 config.toml 不覆盖（§3）。
    ///
    /// 不经 Gateway。生成后填 `.env` 里的 API key，再 `komo config check`。
    Init,
    /// 校验或重载配置（§3）。
    Config {
        #[command(subcommand)]
        action: ConfigCommand,
    },
    /// MCP 服务器（docs/mcp.md）。
    Mcp {
        #[command(subcommand)]
        action: McpCommand,
    },
    /// 账号 OAuth 登录；不经 Gateway，凭证写入数据目录（§3、§13.3）。
    Auth {
        #[command(subcommand)]
        action: AuthCommand,
    },
    /// Skills 目录；只读文件系统，不经 Gateway（§5.6）。
    Skills {
        #[command(subcommand)]
        action: SkillsCommand,
    },
    /// 显示当前生效配置的加载时间与来源文件 mtime，以及上一次校验错误（§3）。
    ///
    /// `--reconcile` 顺带跑一次对账（§8.9：只读观察 + 只写状态，不调工具）。
    Doctor {
        /// 立刻跑一次对账，印出这一趟判定了什么。
        #[arg(long)]
        reconcile: bool,
    },
    /// 从 GitHub release 换掉这个可执行文件（§3、§13.6）。
    ///
    /// 不经 Gateway：换的是**磁盘上那份二进制**，不是在跑的那个进程。最后一步是同目录
    /// `rename`，校验和与试跑都在旧文件还在时做——失败不会留下一个跑不起来的 komo。
    Update,
}

#[derive(Subcommand)]
enum SessionCommand {
    /// 查看会话列表和状态（最新的在前，一次一页）；`--all` 才列出已逻辑删除的（§8.10）。
    List {
        /// 把已逻辑删除（closing / deleted）的会话也列出来。
        #[arg(long)]
        all: bool,
        /// 一页几条；0 = 不分页，一次列完。
        #[arg(long, default_value_t = 50)]
        limit: u32,
        /// 从上一页末尾印出的位置接着列。
        #[arg(long)]
        cursor: Option<String>,
    },
    /// 在各会话的标题与正文里找关键词（空白分开的几个词要在同一条消息里），给出会话、片段与能接着查的 ID。
    Search {
        /// 关键词。
        query: String,
        /// 最多给几个会话（默认 10，上限 50）。
        #[arg(long)]
        limit: Option<u32>,
    },
    /// 逻辑删除一个会话：进 `closing`，不再接受新输入，**内容一个字节都不动**（§8.10）。
    Delete {
        /// 会话 ID。
        session_id: String,
        /// 不等待未完成的 Run：立刻把它们各写一条明确取消，再进 `deleted`。
        #[arg(long)]
        now: bool,
    },
    /// 把一个会话导出成 pi v3 树形 JSONL（带 blob 引用与当前位置）；默认写 stdout。
    Export {
        /// 会话 ID。
        session_id: String,
        /// 写到这个文件，而不是 stdout。
        #[arg(short, long, value_name = "FILE")]
        output: Option<std::path::PathBuf>,
    },
    /// 回收一个会话的内容（`purged`）；引用未处置完会列出要先处理什么（§8.10）。
    Purge {
        /// 会话 ID。
        session_id: String,
    },
}

#[derive(Subcommand)]
enum MonitorCommand {
    /// 列出还在跑的监听：短号、已跑多久、距截止多久、标题、挂它的会话与脚本。
    List {
        /// 带上已结束的（登记里留着的最近几十条）。
        #[arg(long)]
        all: bool,
    },
    /// 停一个监听；结束消息照常交回挂它的会话。
    Stop {
        /// 短号（`komo monitor list` 里的 `#xxxxxx`，`#` 可省）。
        handle: String,
    },
    /// 等一个转到后台的命令或脚本结束：结束了就当场打出结果（之后不再作为消息交回），到时还在跑就说一声。
    /// 对话会话里最多等 9 秒，worker 会话 600 秒；不要循环反复等。
    Wait {
        /// 短号（转后台时给的 `#xxxxxx`，`#` 可省）。
        handle: String,
        /// 最多等几秒（省略时用会话类型的上限）。
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// 挂一个脚本。普通脚本按 stdout 合批唤醒，直接执行的 Cargo 构建、测试和前端 build 默认只在退出时唤醒。
    ///
    /// 脚本写在 `--` 后面。只打印要处理的行，先过滤；管道每段逐行刷新（grep --line-buffered）。
    Start(orchestrate::MonitorStart),
}

#[derive(Subcommand)]
enum RunCommand {
    /// 查看执行过程、工具结果与产物。
    Inspect {
        /// 运行 ID。
        run_id: String,
    },
    /// 请求取消运行。
    Cancel {
        /// 运行 ID。
        run_id: String,
    },
}

#[derive(Subcommand)]
enum GatewayCommand {
    /// 查询后台进程状态；不隐式启动服务（§3）。
    Status,
    /// 停止后台进程；不隐式启动服务（§3）。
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
}

#[derive(Subcommand)]
enum InterventionCommand {
    /// 待处理清单：结果不明、阻塞两类一张表（§7.5）。
    List {
        /// 只看某个会话的。
        #[arg(long)]
        session: Option<String>,
    },
    /// 单项详情：结果不明多一次调用的名字与计划哈希，阻塞印前提为什么没了。
    Show {
        /// 句柄：Run ID。
        handle: String,
    },
    /// 答复一条。结论按种类分派（§7.5）：结果不明 `satisfied` / `not_performed` /
    /// `abandon`，阻塞 `resolve` / `abandon`。没有批量。
    Answer {
        /// 句柄：Run ID。
        handle: String,
        /// 结论词。
        verdict: String,
    },
}

#[derive(Subcommand)]
enum TidyUpCommand {
    /// 开或关一个 Agent 的 Tidy-up（默认开；连续失败 10 次会自动关）。
    #[command(group(clap::ArgGroup::new("switch").required(true).multiple(false).args(["on", "off"])))]
    Set {
        /// 哪个 bot（uuid、uuid 前缀或名字）；省略用默认 bot。
        #[arg(long, alias = "bot")]
        agent: Option<String>,
        #[arg(long)]
        on: bool,
        #[arg(long)]
        off: bool,
    },
}

#[derive(Subcommand)]
enum MemoryCommand {
    /// 按一句话召回长期记忆（Hindsight）。觉得以前聊过、或用户提到过往时先查。作用域由会话决定，没有 scope
    /// 参数；输出每行 `hindsight:<id>  分数  分类  事实日期  正文`。
    Recall {
        /// 查询（一句话）。
        query: String,
        /// 最多几条（默认 8）。
        #[arg(long)]
        limit: Option<u32>,
    },
    /// 记下一句话或一段话，交给 Hindsight 提取。正文从参数或 stdin 来；不超过 2000 字，含密钥的拒绝。
    Retain {
        /// 正文；省略就读 stdin。
        text: Option<String>,
    },
    /// 加一行到 MEMORY.md 顶部（标题之后）：没写日期补今天，已有同一句只刷新日期。正文从参数或 stdin 来；
    /// 在 Run 里按这个会话的 bot，终端里用 --agent / --bot。超过上限（4 KB，共享 2 KB）拒绝。
    Add {
        /// 那一行；省略就读 stdin。
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        /// 关于用户本人的（称呼、家人、所在地、通用偏好）：记进所有 bot 共用的共享记忆。
        #[arg(long)]
        shared: bool,
        /// 到这天为止（YYYY-MM-DD）：过了自动移进 archive。
        #[arg(long)]
        until: Option<String>,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 把 MEMORY.md 里的一行换成新的一行，旧行移到 memory/archive.md。新行没写日期补今天。
    Replace {
        /// 旧行的原文：可以不带开头的「- 日期 」；这样对上不止一行时报错列出候选。
        #[arg(allow_hyphen_values = true)]
        old: String,
        /// 新的一行；省略就读 stdin。
        #[arg(allow_hyphen_values = true)]
        new: Option<String>,
        /// 改共享记忆的那一行。
        #[arg(long)]
        shared: bool,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 几个行操作一次做完，全成或全不成。stdin 每行一个 JSON：`{"add": "…"}`、`{"replace": ["原文", "新的一行"]}`、
    /// `{"forget": "原文"}`。用来在超上限时同一次删旧加新。
    Apply {
        /// 改共享记忆。
        #[arg(long)]
        shared: bool,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 读 bot 的文档：不给主题 = MEMORY.md 全文与主题列表；--archive 读 memory/archive.md；--shared 读共享记忆。
    Read {
        /// 主题名（memory/<主题>.md）。
        topic: Option<String>,
        #[arg(long, conflicts_with = "topic")]
        archive: bool,
        #[arg(long, conflicts_with = "topic")]
        shared: bool,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 整份写一份主题文档 memory/<主题>.md（细节放这里，MEMORY.md 只留一行指向它）。正文从参数或 stdin 来。
    Write {
        /// 主题名：一个词，不带 /，archive 与 journal 是保留名。
        topic: String,
        /// 整份正文；省略就读 stdin。
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 忘掉 MEMORY.md 里的一行：--fact 写那一行的原文（可以不带开头的「- 日期 」；这样对上不止一行时报错列出候选），
    /// 它会移到 memory/archive.md 并记日期。
    /// 在 Run 里按这个会话的 bot；终端里用 --agent / --bot（uuid、uuid 前缀或名字，省略用默认 bot）。
    Forget {
        // MEMORY.md 的行多以 `- ` 开头：不当成参数。
        #[arg(long, allow_hyphen_values = true)]
        fact: String,
        /// 忘掉共享记忆里的那一行。
        #[arg(long)]
        shared: bool,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
    /// 列出 Hindsight 存着的条目（只读）；删除与编辑去 Hindsight 的控制台。
    List {
        /// 按正文筛。
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        offset: Option<u32>,
    },
    /// 把 aux.db 里的内置记忆（生效的与候选的）交给 Hindsight。一次性、可重跑：幂等键
    /// `builtin:<id>@<revision>`，重跑只覆盖。
    Migrate {
        /// 只数一数，不交。
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum SoulCommand {
    /// 整份换掉 SOUL.md（bot 的身份与做事方式）。持久的做事方式变了才改，改完告诉用户。
    /// 正文从参数或 stdin 来；从下一个会话起生效。
    Edit {
        /// 新的全文；省略就读 stdin。
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        #[arg(long, alias = "bot")]
        agent: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// 校验各模型、effort、向量参数、渠道名单及其他配置；只读。
    Check,
    /// 让 Gateway 立即重载配置；校验失败则保留旧配置并返回错误。
    Reload,
}

#[derive(Subcommand)]
enum McpCommand {
    /// 让 Gateway 断开重连 MCP 服务器，等握手完报各自的状态；不用重启 Gateway（docs/mcp.md §2.5）。
    Reconnect {
        /// `[mcp.servers.<name>]` 里的名字；不写就是全部。
        servers: Vec<String>,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Codex 模型走的 ChatGPT 账号 OAuth（§13.3）。
    Codex {
        #[command(subcommand)]
        action: CodexAuthCommand,
    },
    /// `oauth = true` 的 MCP 服务器（docs/mcp.md §2.1）。
    Mcp {
        #[command(subcommand)]
        action: McpAuthCommand,
    },
}

#[derive(Subcommand)]
enum McpAuthCommand {
    /// 打开浏览器授权（授权码 + PKCE），凭证写进数据目录；在跑的 Gateway 下一条消息时自动连上。
    Login {
        /// `[mcp.servers.<name>]` 里的名字。
        server: String,
    },
    /// 各 OAuth 服务器登录了没有、token 何时到期、能否自动刷新；不打印 token。
    Status,
}

#[derive(Subcommand)]
enum CodexAuthCommand {
    /// 设备码登录：显示配对码与网址，轮询直到确认或超时（约 10 分钟）。
    Login,
    /// 账号、邮箱、套餐与过期时间；不打印 token。
    Status,
}

#[derive(Subcommand)]
enum SkillsCommand {
    /// 列出 Skills。
    List,
    /// 查看某个 SKILL.md。
    Inspect {
        /// Skill 名字。
        name: String,
    },
    /// 启用。
    Enable {
        /// Skill 名字。
        name: String,
    },
    /// 停用。
    Disable {
        /// Skill 名字。
        name: String,
    },
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    // §13.4 reqwest 行：reqwest 用 `rustls-no-provider`，进程里必须由我们自己装上
    // ring provider。这一步必须发生在任何网络线程之前——特别是飞书 ws 线程启动之前，
    // 否则第一次握手会因为没有默认 provider 而 panic。
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("安装 rustls ring provider");

    let cli = Cli::parse();
    let home = connect::komo_home();

    let code = match dispatch(cli, &home).await {
        Ok(Some(text)) => {
            if !text.is_empty() {
                println!("{text}");
            }
            0
        }
        Ok(None) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    std::process::exit(code);
}

/// 裸 `komo` 与 `komo web` 是同一件事：终端里没有对话入口，对话在网页（与渠道）里。
fn command_of(cli: Cli) -> Command {
    cli.command.unwrap_or(Command::Web { no_open: false })
}

/// `komo web`：确保 Gateway 就绪，打开它的网页。
///
/// 拿着本机令牌就换一条一次性登录链接打开，浏览器直接是登录状态；换不到（连的是远程 Gateway、
/// 或者 Gateway 是还没有这个接口的旧版本）就只打开地址，登录由网页走 OIDC。
async fn web(home: &Path, no_open: bool) -> Result<Option<String>, String> {
    init_tracing(None, None);
    let client = connect::connect_or_start(home).await?;
    let base = client.base_url();
    let (url, note) = match client.local_link().await {
        Ok(link) => (
            format!("{}{}", base.trim_end_matches('/'), link.path),
            "（一次性登录链接，两分钟内有效；浏览器会记住登录 30 天）",
        ),
        Err(error) => {
            tracing::debug!(%error, "换不到本机登录链接，只打开地址");
            (
                base,
                "（没登录时网页会跳去身份提供方；机器上没有浏览器就从自己的电脑打开 Gateway 的公开地址）",
            )
        }
    };
    if !no_open && !commands::open_in_browser(&url) {
        eprintln!("没能自动打开浏览器，请手动打开下面的链接。");
    }
    Ok(Some(format!("{url}\n{note}")))
}

/// 跑一条命令。`Ok(None)` = 这条命令自己管输出（前台 Gateway）。
async fn dispatch(cli: Cli, home: &Path) -> Result<Option<String>, String> {
    match command_of(cli) {
        Command::CodemodeWorker => std::process::exit(komo_tools::codemode::worker::run()),
        Command::Web { no_open } => web(home, no_open).await,
        // 不经本机 Gateway：登录与退出都直接对远程那台说话。
        Command::Login { url, name, no_open } => login::login(home, &url, name.as_deref(), no_open)
            .await
            .map(Some),
        Command::Logout => login::logout(home).await.map(Some),
        Command::Gateway { foreground, action } => gateway(home, foreground, action).await,
        // 不经 Gateway（§3）：Gateway 起来要先有配置，这条命令就是生成那份配置。
        Command::Init => commands::init(home).map(Some),
        Command::Doctor { reconcile } => commands::doctor(home, reconcile).await.map(Some),
        // 也不经 Gateway（§3）：它换的是磁盘上那份二进制，与在跑的那个进程无关。
        Command::Update => update::run(home).await.map(Some),
        // 不经 Gateway（§3、§13.3）：设备码登录直接落盘，落盘。
        Command::Auth { action } => match action {
            AuthCommand::Codex { action } => match action {
                CodexAuthCommand::Login => {
                    let path = komo_gateway::codex_auth::credentials_path(home);
                    let mut out = std::io::stderr();
                    komo_gateway::codex_auth::login(&path, &mut out)
                        .await
                        .map(|creds| {
                            Some(format!(
                                "ChatGPT 登录成功，凭证已写入 {}（账号 {}）",
                                path.display(),
                                creds.account_id
                            ))
                        })
                        .map_err(|error| error.to_string())
                }
                CodexAuthCommand::Status => commands::auth_codex_status(home).map(Some),
            },
            AuthCommand::Mcp { action } => match action {
                McpAuthCommand::Login { server } => {
                    commands::auth_mcp_login(home, &server).await.map(Some)
                }
                McpAuthCommand::Status => commands::auth_mcp_status(home).map(Some),
            },
        },
        Command::Skills { action } => {
            use commands::SkillsAction;
            let action = match &action {
                SkillsCommand::List => SkillsAction::List,
                SkillsCommand::Inspect { name } => SkillsAction::Inspect(name),
                SkillsCommand::Enable { name } => SkillsAction::Enable(name),
                SkillsCommand::Disable { name } => SkillsAction::Disable(name),
            };
            commands::skills(home, action).map(Some)
        }
        // 在 Run 里派活 / 挂监听：只连本机已经在跑的 Gateway，不去启动它（调用方就是它起的）。
        other if runs_in_a_run(&other) => {
            let client = connect::connect(home).await?;
            operator(other, &client).await.map(Some)
        }
        // 在 Run 里管 automation / look-around：同样只连本机。
        other
            if matches!(
                other,
                Command::Automation { .. } | Command::LookAround { .. } | Command::Suggest { .. }
            ) && orchestrate::Identity::from_env().is_some() =>
        {
            let client = connect::connect(home).await?;
            operator(other, &client).await.map(Some)
        }
        // 其余都要一个在跑的 Gateway。
        other => {
            let client = connect::connect_or_start(home).await?;
            operator(other, &client).await.map(Some)
        }
    }
}

/// 只能在 Run 里跑的命令（`worker start|send`、`monitor start`、`context …`）。
fn runs_in_a_run(command: &Command) -> bool {
    match command {
        Command::Worker { action } => orchestrate::needs_run(action),
        Command::Monitor { action } => matches!(action, MonitorCommand::Start(_)),
        Command::Item {
            action: items::GoalCommand::Wait { script, .. },
        } => !script.is_empty(),
        Command::Context { .. } => true,
        Command::Bot { action } => bot_mail::needs_run(action),
        Command::Suggest { action } => matches!(action, orchestrate::SuggestCommand::Add { .. }),
        _ => false,
    }
}

async fn operator(command: Command, client: &komo_client::KomoClient) -> Result<String, String> {
    match command {
        Command::Session { action } => match action {
            SessionCommand::List { all, limit, cursor } => {
                commands::session_list(client, all, limit, cursor).await
            }
            SessionCommand::Search { query, limit } => {
                commands::session_search(client, &query, limit).await
            }
            SessionCommand::Delete { session_id, now } => {
                commands::session_delete(client, &session_id, now).await
            }
            SessionCommand::Export { session_id, output } => {
                commands::session_export(client, &session_id, output.as_deref()).await
            }
            SessionCommand::Purge { session_id } => {
                commands::session_purge(client, &session_id).await
            }
        },
        Command::Run { action } => match action {
            RunCommand::Inspect { run_id } => commands::run_inspect(client, &run_id).await,
            RunCommand::Cancel { run_id } => commands::run_cancel(client, &run_id).await,
        },
        Command::Intervention { action } => match action {
            InterventionCommand::List { session } => {
                commands::intervention_list(client, session.as_deref()).await
            }
            InterventionCommand::Show { handle } => {
                commands::intervention_show(client, &handle).await
            }
            InterventionCommand::Answer { handle, verdict } => {
                commands::intervention_answer(client, &handle, &verdict).await
            }
        },
        Command::Soul { action } => match action {
            SoulCommand::Edit { text, agent } => commands::soul_edit(client, text, agent).await,
        },
        Command::Memory { action } => match action {
            MemoryCommand::Recall { query, limit } => {
                commands::memory_recall(client, query, limit).await
            }
            MemoryCommand::Retain { text } => commands::memory_retain(client, text).await,
            MemoryCommand::Forget {
                fact,
                shared,
                agent,
            } => commands::memory_forget(client, fact, shared, agent).await,
            MemoryCommand::Add {
                text,
                shared,
                until,
                agent,
            } => commands::memory_add(client, text, shared, until, agent).await,
            MemoryCommand::Replace {
                old,
                new,
                shared,
                agent,
            } => commands::memory_replace(client, old, new, shared, agent).await,
            MemoryCommand::Apply { shared, agent } => {
                commands::memory_apply(client, shared, agent).await
            }
            MemoryCommand::Read {
                topic,
                archive,
                shared,
                agent,
            } => commands::memory_read(client, topic, archive, shared, agent).await,
            MemoryCommand::Write { topic, text, agent } => {
                commands::memory_write(client, topic, text, agent).await
            }
            MemoryCommand::List {
                query,
                limit,
                offset,
            } => commands::memory_list(client, query, limit, offset).await,
            MemoryCommand::Migrate { dry_run } => commands::memory_migrate(client, dry_run).await,
        },
        Command::Monitor { action } => match action {
            MonitorCommand::List { all } => commands::monitor_list(client, all).await,
            MonitorCommand::Stop { handle } => commands::monitor_stop(client, &handle).await,
            MonitorCommand::Wait { handle, timeout } => {
                commands::monitor_wait(client, &handle, timeout).await
            }
            MonitorCommand::Start(args) => orchestrate::monitor_start(client, args).await,
        },
        Command::Worker { action } => orchestrate::worker(client, action).await,
        Command::Bot { action } => bot_mail::bot(client, action).await,
        Command::Context { action } => orchestrate::context(client, action).await,
        Command::Automation { action } => orchestrate::automation(client, action).await,
        Command::LookAround { action } => orchestrate::look_around(client, action).await,
        Command::Suggest { action } => orchestrate::suggest(client, action).await,
        Command::TidyUp { action } => match action {
            TidyUpCommand::Set { agent, on, .. } => commands::tidy_up_set(client, agent, on).await,
        },
        Command::Item { action } => items::goal(client, action).await,
        Command::Config { action } => match action {
            ConfigCommand::Check => commands::config_check(client).await,
            ConfigCommand::Reload => commands::config_reload(client).await,
        },
        Command::Mcp { action } => match action {
            McpCommand::Reconnect { servers } => commands::mcp_reconnect(client, servers).await,
        },
        _ => Err("没有这条命令".into()),
    }
}

/// `komo gateway [--foreground] [status|stop|restart]`（§3）。
async fn gateway(
    home: &Path,
    foreground: bool,
    action: Option<GatewayCommand>,
) -> Result<Option<String>, String> {
    use komo_gateway::service::units;

    match action {
        // 前台运行：服务管理器起的就是这一种。
        None if foreground => {
            // OTLP 端点是启动期键：在装 tracing 之前读，exporter 随 subscriber 一起建好。
            // 读不出配置不在这里报——`run` 自己会带着原因失败。
            let endpoint =
                komo_gateway::config::load_config(&komo_gateway::config::LoadOptions::at(home))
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
            })
            .await
            .map_err(|error| error.to_string());
            if let Some(telemetry) = telemetry {
                // SDK 的线程要 join、blocking reqwest 不能在 async 上下文里 drop。
                let _ = tokio::task::spawn_blocking(move || telemetry.shutdown()).await;
            }
            outcome?;
            Ok(None)
        }
        // 后台启动，等就绪后返回。
        None => {
            init_tracing(None, None);
            connect::request_start(home)?;
            let client = connect::wait_ready(home).await?;
            let health = client.health().await.map_err(|error| error.to_string())?;
            Ok(Some(format!(
                "Gateway 就绪：{}（实例 {}）",
                client.base_url(),
                health.instance_id
            )))
        }
        Some(GatewayCommand::Status) => match connect::connect(home).await {
            Ok(client) => {
                let health = client.health().await.map_err(|error| error.to_string())?;
                let managed = units::status().unwrap_or_else(|error| format!("（{error}）"));
                Ok(Some(format!(
                    "在跑：{}（实例 {}，启动于 {}）\n服务管理器：{}{}",
                    client.base_url(),
                    health.instance_id,
                    health.started_at,
                    managed.trim(),
                    // 单元名是全局的：**单元在服务哪个数据目录**与"这个命令连的是哪一个"
                    // 是两件事，不一致时正是出事时的样子（见 `units::owns_unit`）。
                    units::installed_home(&connect::user_home())
                        .map(|installed| if units::same_home(&installed, home) {
                            format!("（单元服务 {}）", installed.display())
                        } else {
                            format!("（单元服务 {}，**不是**这个数据目录）", installed.display())
                        })
                        .unwrap_or_else(|| "（还没装单元）".to_string())
                )))
            }
            // **不隐式启动服务**（§3）。
            Err(error) => Ok(Some(format!("没在跑：{error}"))),
        },
        Some(GatewayCommand::Stop { after_pid }) => {
            if after_pid.is_none() && units::inside_gateway() {
                let by = units::defer(&connect::user_home(), home, units::Deferred::Stop)
                    .map_err(|error| error.to_string())?;
                return Ok(Some(format!(
                    "这条命令跑在 Gateway 自己里面：等它结束、结果记进会话之后再停（{by}）。\
                     停下之后要在终端里跑 `komo gateway` 才会再起来"
                )));
            }
            wait_for_caller(after_pid);
            units::stop(&connect::user_home(), home).map_err(|error| error.to_string())?;
            Ok(Some("已请服务管理器停止 Gateway".into()))
        }
        Some(GatewayCommand::Restart { after_pid }) => {
            if after_pid.is_none() && units::inside_gateway() {
                let by = units::defer(&connect::user_home(), home, units::Deferred::Restart)
                    .map_err(|error| error.to_string())?;
                return Ok(Some(format!(
                    "这条命令跑在 Gateway 自己里面：等它结束、结果记进会话之后再重启（{by}）。\
                     重启时事件订阅会断开几秒，之后自己重连"
                )));
            }
            wait_for_caller(after_pid);
            units::restart(&connect::user_home(), home).map_err(|error| error.to_string())?;
            let client = connect::wait_ready(home).await?;
            Ok(Some(format!("Gateway 已重启：{}", client.base_url())))
        }
    }
}

/// `--after-pid`：先等发起的那条命令退出，再留一点时间让 Gateway 把那次调用的结果落盘、
/// 把那条 Run 收尾——这正是推迟的目的（`units::defer`）。
fn wait_for_caller(after_pid: Option<u32>) {
    if let Some(pid) = after_pid {
        komo_gateway::service::units::wait_for_exit(pid, std::time::Duration::from_secs(30));
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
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

    /// 终端里没有对话入口：裸 `komo` 与 `komo web` 是同一件事（打开 Gateway 的网页）。
    #[test]
    fn bare_komo_is_komo_web() {
        assert!(matches!(
            command_of(Cli::parse_from(["komo"])),
            Command::Web { no_open: false }
        ));
        assert!(matches!(
            command_of(Cli::parse_from(["komo", "web", "--no-open"])),
            Command::Web { no_open: true }
        ));
        // 已经删掉的子命令不再能解析。
        for gone in ["home", "resume"] {
            assert!(Cli::try_parse_from(["komo", gone, "x"]).is_err(), "{gone}");
        }
    }

    /// `komo web` 连上发现文件指的 Gateway：换得到本机登录链接就印链接，换不到（远程 / 旧版本）就印地址。
    #[tokio::test]
    async fn web_opens_a_local_login_link_or_falls_back_to_the_address() {
        use axum::routing::{get, post};
        use axum::{Json, Router};
        use komo_kernel::protocol::PROTOCOL_VERSION;
        use komo_kernel::protocol::http::{HealthResponse, LocalLinkResponse};

        let _ = rustls::crypto::ring::default_provider().install_default();

        async fn run(with_link: bool) -> (String, String) {
            let dir = tempfile::tempdir().expect("临时数据目录");
            let health = HealthResponse {
                instance_id: "inst-1".into(),
                version: "test".into(),
                protocol_version: PROTOCOL_VERSION,
                started_at: jiff::Timestamp::now(),
                data_dir: dir.path().to_string_lossy().to_string(),
                telemetry: Default::default(),
            };
            let mut app = Router::new().route("/healthz", get(move || async move { Json(health) }));
            if with_link {
                app = app.route(
                    "/v1/auth/local-link",
                    post(|| async {
                        Json(LocalLinkResponse {
                            path: "/auth/local?code=abc".into(),
                        })
                    }),
                );
            }
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("绑定 loopback");
            let base_url = format!("http://{}", listener.local_addr().expect("本地地址"));
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            std::fs::create_dir_all(dir.path().join("runtime")).expect("runtime 目录");
            std::fs::write(
                dir.path().join("runtime/gateway.json"),
                serde_json::json!({
                    "instance_id": "inst-1",
                    "base_url": base_url,
                    "protocol_version": PROTOCOL_VERSION,
                    "token": "local-token",
                })
                .to_string(),
            )
            .expect("写发现文件");
            let out = web(dir.path(), true)
                .await
                .expect("komo web")
                .expect("有输出");
            server.abort();
            (base_url, out)
        }

        let (base_url, out) = run(true).await;
        assert!(
            out.starts_with(&format!("{base_url}/auth/local?code=abc\n")),
            "{out}"
        );
        let (base_url, out) = run(false).await;
        assert!(out.starts_with(&format!("{base_url}\n")), "{out}");
    }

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
        let Some(Command::Gateway {
            action: Some(GatewayCommand::Restart { after_pid }),
            ..
        }) = Cli::parse_from(["komo", "gateway", "restart"]).command
        else {
            panic!("解析不出 restart");
        };
        assert_eq!(after_pid, None);
        let Some(Command::Gateway {
            action: Some(GatewayCommand::Stop { after_pid }),
            ..
        }) = Cli::parse_from(["komo", "gateway", "stop", "--after-pid", "42"]).command
        else {
            panic!("解析不出 stop --after-pid");
        };
        assert_eq!(after_pid, Some(42));
    }

    /// §3 的命令表里那几条要能解析出来。
    #[test]
    fn the_documented_commands_parse() {
        assert!(Cli::parse_from(["komo"]).command.is_none());
        assert!(matches!(
            Cli::parse_from(["komo", "web", "--no-open"]).command,
            Some(Command::Web { no_open: true })
        ));
        assert!(matches!(
            Cli::parse_from(["komo", "gateway", "--foreground"]).command,
            Some(Command::Gateway {
                foreground: true,
                action: None
            })
        ));
        assert!(matches!(
            Cli::parse_from(["komo", "gateway", "status"]).command,
            Some(Command::Gateway {
                action: Some(GatewayCommand::Status),
                ..
            })
        ));
        assert!(matches!(
            Cli::parse_from(["komo", "config", "check"]).command,
            Some(Command::Config {
                action: ConfigCommand::Check
            })
        ));
        assert!(matches!(
            Cli::parse_from(["komo", "update"]).command,
            Some(Command::Update)
        ));
        assert!(matches!(
            Cli::parse_from(["komo", "init"]).command,
            Some(Command::Init)
        ));
    }

    /// `komo memory` 只有四个子命令，而且 recall 没有 scope 参数：作用域只由会话决定（`docs/lean.md` §5.5）。
    #[test]
    fn memory_commands_parse_and_refuse_a_scope() {
        for args in [
            &["memory", "recall", "我的 homelab 跑了哪些服务"][..],
            &["memory", "recall", "发布", "--limit", "3"],
            &["memory", "retain", "空调设 26 度"],
            &["memory", "retain"],
            &[
                "memory", "list", "--query", "空调", "--limit", "10", "--offset", "20",
            ],
            &["memory", "migrate", "--dry-run"],
            &["memory", "add", "以后周报用表格"],
            &["memory", "add", "--bot", "ledger"],
            &["memory", "replace", "- 2026-12-01 用 npm", "用 pnpm"],
            &["memory", "replace", "- 2026-12-01 用 npm"],
            &["memory", "add", "- 2026-12-01 用 pnpm"],
            &["memory", "forget", "--fact", "- 2026-12-01 用 pnpm"],
            &["memory", "read"],
            &["memory", "read", "tooling"],
            &["memory", "read", "--archive"],
            &["memory", "read", "--shared", "--archive"],
            &["memory", "add", "x", "--shared"],
            &["memory", "add", "x", "--until", "2026-12-13"],
            &["memory", "replace", "- a", "b", "--shared"],
            &["memory", "forget", "--fact", "- a", "--shared"],
            &["memory", "write", "tooling", "# 工具"],
            &["soul", "edit", "你是管家。"],
            &["soul", "edit", "--agent", "ledger"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_ok(), "{args:?}");
        }
        for args in [
            &["memory", "recall", "x", "--scope", "agent:helper"][..],
            &["memory", "search", "x"],
            &["memory", "read", "tooling", "--shared"],
            &["memory", "read", "tooling", "--archive"],
            &["memory", "write"],
            &["memory", "forget", "m-1", "--revision", "1"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?}");
        }
    }

    /// `komo goal` / `komo item`（docs/goals.md §4）：每个动词都解析得出，`--due` 与
    /// `--no-due` 只能给一个，`--revision` 跟在任何改动后面。
    #[test]
    fn goal_commands_parse() {
        for args in [
            &[
                "goal",
                "add",
                "--title",
                "发布观察",
                "--done-means",
                "做完",
                "--next",
                "看 5xx",
                "--due",
                "2026-11-01",
            ][..],
            &["goal", "next", "g-1", "提工单", "--revision", "3"],
            &[
                "goal",
                "wait",
                "g-1",
                "--for",
                "SRE 审批",
                "--wake",
                "k3x9qa",
            ],
            &["goal", "resume", "g-1", "--next", "看意见"],
            &["goal", "park", "g-1"],
            &["goal", "done", "g-1"],
            &["goal", "drop", "g-1"],
            &["goal", "reopen", "g-1"],
            &["goal", "edit", "g-1", "--title", "新标题", "--no-due"],
            &["goal", "list", "--all"],
            &["goal", "show", "g-1"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_ok(), "{args:?}");
        }
        assert!(
            Cli::try_parse_from([
                "komo",
                "goal",
                "edit",
                "g-1",
                "--due",
                "2026-11-01",
                "--no-due"
            ])
            .is_err()
        );
        let Some(Command::Item {
            action: items::GoalCommand::Done { .. },
        }) = Cli::parse_from(["komo", "goal", "done", "g-1", "--revision", "2"]).command
        else {
            panic!("解析不出 goal done");
        };
    }

    /// `komo goal link|unlink`（docs/goals.md §8）：只挂 monitor；定时不再是挂上去的引用。
    #[test]
    fn link_commands_take_a_monitor_and_no_longer_a_cron_job() {
        for args in [
            &[
                "goal",
                "link",
                "g-1",
                "--monitor",
                "sess-1:#3f2a",
                "--revision",
                "2",
            ][..],
            &["goal", "unlink", "g-1", "--monitor", "sess-1:#3f2a"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_ok(), "{args:?}");
        }
        assert!(
            Cli::try_parse_from(["komo", "goal", "link", "g-1", "--cron", "job-1"]).is_err(),
            "定时不再挂在目标上"
        );
        assert!(
            Cli::try_parse_from(["komo", "goal", "link", "g-1"]).is_err(),
            "没给 monitor"
        );
        assert!(
            Cli::try_parse_from(["komo", "cron", "list"]).is_err(),
            "独立的 komo cron 已经没有了"
        );
    }

    /// `komo item add` 照 docs/lean.md §2.2：`--title T` 与必填的 `--done-means`，不接受位置参数的标题，
    /// 也没有定时的选项（定时归 `komo automation create --item`）；改定时、去掉、立即触发的旧动词同样不在
    /// item 上；`komo area` 这一组命令整体删了（area 并进 automation，docs/lean.md §2.2）。
    #[test]
    fn item_add_takes_a_title_flag_and_done_means_and_no_schedule_options() {
        for kind in ["goal", "item"] {
            let parsed = Cli::parse_from([
                "komo",
                kind,
                "add",
                "--title",
                "发布观察",
                "--done-means",
                "线上 5xx 低于 0.1%",
                "--next",
                "看 AB 组",
                "--due",
                "2026-12-31",
            ]);
            let Some(Command::Item {
                action:
                    items::GoalCommand::Add {
                        title,
                        done_means,
                        next,
                        ..
                    },
            }) = parsed.command
            else {
                panic!("解析不出 {kind} add");
            };
            assert_eq!(title, "发布观察");
            assert_eq!(done_means, "线上 5xx 低于 0.1%");
            assert_eq!(next.as_deref(), Some("看 AB 组"));
        }
        for args in [
            // 位置参数的标题不再接受。
            &["item", "add", "发布观察", "--done-means", "做完"][..],
            // 完成标准必填。
            &["item", "add", "--title", "发布观察"],
            // 标题必填。
            &["item", "add", "--done-means", "做完"],
            // 定时的选项已经并进 `komo automation`。
            &[
                "item",
                "add",
                "--title",
                "t",
                "--done-means",
                "d",
                "--schedule",
                "0 9 * * *",
            ],
            &[
                "item",
                "add",
                "--title",
                "t",
                "--done-means",
                "d",
                "--prompt",
                "整理",
            ],
            &[
                "item",
                "add",
                "--title",
                "t",
                "--done-means",
                "d",
                "--command",
                "ls",
            ],
            &[
                "item",
                "add",
                "--title",
                "t",
                "--done-means",
                "d",
                "--timezone",
                "UTC",
            ],
            &[
                "item",
                "add",
                "--title",
                "t",
                "--done-means",
                "d",
                "--pause",
            ],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?} 不该能解析");
        }
        for cmd in [
            &["goal", "schedule", "g-1"][..],
            &["item", "unschedule", "g-1"],
        ] {
            let argv = std::iter::once("komo").chain(cmd.iter().copied());
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "{cmd:?} 已并进 automation"
            );
        }
    }

    /// `komo area` 这一组命令已经没有了（lean §2.2：area 并进 automation）；留下的只有迁移用的
    /// `komo automation migrate-areas`。
    #[test]
    fn the_area_command_group_is_gone_but_the_migration_command_stays() {
        for args in [
            &["area", "list"][..],
            &["area", "add", "值班轮换"],
            &["area", "add", "值班轮换", "--schedule", "0 9 * * *"],
            &["area", "show", "a-1"],
            &["area", "retire", "a-1"],
            &["area", "link", "a-1", "--monitor", "sess-1:3f2a"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?} 不该能解析");
        }
        assert!(Cli::try_parse_from(["komo", "automation", "migrate-areas"]).is_ok());
        let help = <Cli as clap::CommandFactory>::command()
            .render_help()
            .to_string();
        assert!(!help.contains("领域"), "顶层帮助里不再有领域：{help}");
    }

    /// `komo tidy-up set` 恰好给 --on 或 --off；`komo memory forget` 要 --fact（docs/lean.md §2.2）。
    #[test]
    fn tidy_up_set_and_memory_forget_parse_as_documented() {
        let parsed = Cli::parse_from(["komo", "tidy-up", "set", "--agent", "research", "--off"]);
        let Some(Command::TidyUp {
            action: TidyUpCommand::Set { agent, on, off },
        }) = parsed.command
        else {
            panic!("解析不出 tidy-up set");
        };
        assert_eq!((agent.as_deref(), on, off), (Some("research"), false, true));
        for argv in [
            &["komo", "tidy-up", "set"][..],
            &["komo", "tidy-up", "set", "--on", "--off"],
            &["komo", "memory", "forget"],
        ] {
            assert!(Cli::try_parse_from(argv).is_err(), "{argv:?}");
        }
        let parsed = Cli::parse_from([
            "komo",
            "memory",
            "add",
            "- 本周出差",
            "--shared",
            "--until",
            "2026-12-13",
        ]);
        let Some(Command::Memory {
            action:
                MemoryCommand::Add {
                    text,
                    shared,
                    until,
                    ..
                },
        }) = parsed.command
        else {
            panic!("解析不出 memory add");
        };
        assert_eq!(
            (text.as_deref(), shared, until.as_deref()),
            (Some("- 本周出差"), true, Some("2026-12-13"))
        );
        assert!(Cli::try_parse_from(["komo", "memory", "apply", "--shared"]).is_ok());
        let parsed = Cli::parse_from(["komo", "memory", "forget", "--fact", "2026-12-01 用 pnpm"]);
        let Some(Command::Memory {
            action: MemoryCommand::Forget { fact, agent, .. },
        }) = parsed.command
        else {
            panic!("解析不出 memory forget");
        };
        assert_eq!((fact.as_str(), agent), ("2026-12-01 用 pnpm", None));
    }

    /// `komo automation`（docs/lean.md §2.2）：创建恰好给一个时间；一次性与重复的写法都能解析；
    /// `worker` / `monitor start` 的参数也在这里过一遍。
    #[test]
    fn automation_worker_and_monitor_start_parse_as_documented() {
        for args in [
            &["automation", "create", "--after", "20m", "--note", "看 CI"][..],
            &["automation", "create", "--at", "2026-12-06T09:00:00+08:00"],
            &["automation", "create", "--every", "1h", "--item", "g-1"],
            &[
                "automation",
                "create",
                "--cron",
                "0 9 * * *",
                "--timezone",
                "UTC",
                "--item",
                "g-1",
            ],
            &["automation", "list", "--all"],
            &["automation", "show", "a7"],
            &["automation", "remove", "a7"],
            &["automation", "run", "g-1"],
            &["automation", "runs", "g-1"],
            &["automation", "migrate-areas"],
            &["worker", "start", "--title", "排查", "--fork"],
            &[
                "worker", "start", "--title", "排查", "--model", "fast", "--effort", "low",
                "--again",
            ],
            &[
                "worker",
                "start",
                "--title",
                "排查",
                "--item",
                "i-3",
                "--worktree",
            ],
            &["worker", "send", "#k3x9qa"],
            &["worker", "send", "#k3x9qa", "--item", "i-3"],
            &["worker", "status", "k3x9qa"],
            &["worker", "list", "--all"],
            &["worker", "stop", "k3x9qa"],
            &["worker", "archive", "k3x9qa"],
            &["worker", "archive", "#k3x9qa", "--stop"],
            &["worker", "unarchive", "k3x9qa"],
            &["worker", "delete", "k3x9qa"],
            &["task", "stop", "k3x9qa"],
            &[
                "monitor", "start", "--title", "CI", "--stream", "--", "cargo", "test",
            ],
            &["context", "working"],
            &["context", "working", "--write"],
            &["context", "working", "--clear"],
            &["context", "show"],
            &["context", "show", "--from", "12"],
            &["context", "drop", "12-30"],
            &["context", "replace", "12"],
            &[
                "monitor",
                "start",
                "--title",
                "CI",
                "--timeout",
                "30m",
                "--on-exit",
                "--",
                "gh",
                "pr",
                "checks",
            ],
            &[
                "monitor",
                "start",
                "--title",
                "CI",
                "--resume-after-restart",
                "--",
                "poll.sh",
            ],
            &[
                "monitor", "start", "--title", "CI", "--item", "i-3", "--", "poll.sh",
            ],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_ok(), "{args:?}");
        }
        for args in [
            &["automation", "create"][..],
            &[
                "monitor",
                "start",
                "--title",
                "CI",
                "--on-exit",
                "--stream",
                "--",
                "cargo",
                "test",
            ],
            &["automation", "create", "--after", "20m", "--every", "1h"],
            &["automation", "create", "--at", "x", "--cron", "* * * * *"],
            &["monitor", "start", "--title", "CI"],
            &["context", "working", "--write", "--clear"],
            &["context", "drop"],
            &["context", "replace"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?} 该被拒");
        }
    }

    /// `komo mcp reconnect` 不点名就是全部，点名可以点几台。
    #[test]
    fn mcp_reconnect_takes_zero_or_more_servers() {
        let servers = |args: &[&str]| match Cli::parse_from(args).command {
            Some(Command::Mcp {
                action: McpCommand::Reconnect { servers },
            }) => servers,
            _ => panic!("解析不出 mcp reconnect"),
        };
        assert!(servers(&["komo", "mcp", "reconnect"]).is_empty());
        assert_eq!(
            servers(&["komo", "mcp", "reconnect", "devops-mcp-prod", "cloudflare"]),
            vec!["devops-mcp-prod", "cloudflare"]
        );
    }

    #[test]
    fn monitor_delivery_flags_are_exclusive() {
        for mode in ["--silent", "--on-failure"] {
            let base = ["komo", "monitor", "start", "--title", "CI", mode];
            assert!(Cli::try_parse_from(base.into_iter().chain(["--", "true"])).is_ok());
            for other in [
                "--stream",
                "--on-exit",
                "--silent",
                "--on-failure",
                "--item=i-3",
            ] {
                assert!(
                    Cli::try_parse_from(base.into_iter().chain([other, "--", "true"])).is_err()
                );
            }
        }
    }

    /// `komo item` 的工作模型命令（docs/lean.md §2.2、§7）：add 带完成标准，wait 带 `--for` 与 `--wake`，
    /// ask 带选项与推荐项，answer 是位置参数；note 的正文从 stdin 读，不是参数。
    #[test]
    fn item_work_model_commands_parse_as_documented() {
        for args in [
            &[
                "item",
                "add",
                "--title",
                "发布观察",
                "--done-means",
                "线上 5xx 低于 0.1%",
            ][..],
            &[
                "item",
                "wait",
                "i-3",
                "--for",
                "CI 跑完",
                "--wake",
                "k3x9qa",
            ],
            &[
                "item",
                "wait",
                "i-3",
                "--for",
                "CI 跑完",
                "--wake",
                "monitor:#3f2a",
            ],
            &[
                "item",
                "wait",
                "i-3",
                "--for",
                "CI 结束",
                "--",
                "./check-ci.sh",
            ],
            &["item", "done", "i-3", "--force"],
            &["item", "edit", "i-3", "--done-means", "新的标准"],
            &["item", "note", "i-3"],
            &[
                "item",
                "ask",
                "i-3",
                "--question",
                "要不要现在回滚？",
                "--option",
                "A. 立即回滚",
                "--option",
                "B. 先观察 30 分钟",
                "--recommend",
                "B. 先观察 30 分钟",
            ],
            &[
                "item",
                "ask",
                "i-3",
                "--question",
                "换个问法",
                "--option",
                "A",
                "--option",
                "B",
                "--replace",
                "q1",
            ],
            &["item", "answer", "i-3", "q2", "B. 先观察 30 分钟"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_ok(), "{args:?}");
        }
        // add 没写完成标准、问题没有选项、wait 少了 --for、answer 少了答复：clap 就拒。
        for args in [
            &["item", "add", "--title", "发布观察"][..],
            &["item", "ask", "i-3", "--question", "回滚吗？"],
            &["item", "wait", "i-3"],
            &[
                "item", "wait", "i-3", "--for", "CI", "--wake", "k3x9qa", "--", "true",
            ],
            &["item", "answer", "i-3", "q2"],
        ] {
            let argv = std::iter::once("komo").chain(args.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{args:?}");
        }
    }
}

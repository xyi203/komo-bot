# MCP

> 状态：现行规格，已落地（2026-10-08）。与 `docs/komo_bot.md` 冲突处以本文为准。codemode 见
> `docs/codemode.md`。2026-10-14 起 MCP 工具默认只在 codemode 里调（§3，照 pi 的 exposure）。

## 1. 形状

MCP 服务器是**操作者接进来的工具来源**，不是第七个基础工具。每个 MCP 工具注册成一个普通的
`Tool`（`komo-tools/src/tools/mcp.rs`），与内置工具走同一条路：`prepare` 出计划 → 能力面核对 →
`start_call` → 执行 → 落账（2026-10-11 起没有 Policy 与审批，见 `docs/komo_bot.md` §7）。没有第二条执行路径。

```text
config.toml [mcp.servers.<name>]
   │  Gateway 启动时（build_tools）每台后台连，不等握手（§2.4）；30s 连不上算失败，后台隔一阵再连（§2.2）
   ▼
rmcp 客户端（stdio 子进程 / Streamable HTTP）── 握手（§2.9，取 instructions）+ tools/list
   ▼
McpTool × N，名字 mcp__<server>__<tool>，挂进工具目录（exposure = hidden 的不挂）
   ▼
Profile 的 tools 照常挑（省略 = 全部，含 MCP）；Run 受理时冻结进能力面
   ▼
exposure = codemode（默认）：不进交给模型的 schema，脚本里调；direct：照常声明
```

## 2. 配置

```toml
[mcp.servers.github]
command   = "npx"
args      = ["-y", "@modelcontextprotocol/server-github"]
env       = ["GITHUB_TOKEN"]          # 从 .env 带进子进程的变量名
read_only = ["search_issues", "get_issue"]

[mcp.servers.docs]
url              = "https://mcp.example.com/mcp"
bearer_token_env = "DOCS_TOKEN"       # .env 里的变量名
tools            = ["lookup"]          # 白名单；省略 = 服务器列出的全部
description      = "内部文档检索"      # 系统提示里这台服务器的那一行（§3）
exposure         = "codemode"          # 默认；direct / hidden（§3）
tool_exposure    = { lookup = "direct", "delete_*" = "hidden" }
outward          = ["publish_*"]       # 对外工具：无人值守的 Run 调它先确认（docs/confirm.md）
enabled          = false               # 整台关闭（§2.8）；省略 = 开
disabled_tools   = ["delete_issue"]    # 单独关掉的工具（原名，§2.8）；省略 = 都开
```

- `command`、`url`、`builtin` 恰好写一个（`builtin` 目前只有 `"outlook"`，§2.10）；`args` / `env` 只配 `command`，`bearer_token_env` 只配 `url`。
- 凭证只在保险库「Komo 自己用」那组（本文写作 `.env` 变量，`docs/vault.md` §2）。**stdio 子进程不继承 Gateway 的环境**：先清空，只放回 `PATH`、`HOME`、`USER`、
  `LANG`、`TMPDIR`、`SHELL`，再加 `env` 列出的变量。HTTP 的 token 同理。
- 整段**热重载即生效**（`ConfigSnapshot.mcp`，2026-10-17 起；之前在 `start_only` 里、要重启）：
  增删改服务器不用 `komo gateway restart`，见 §2.3。
- 校验：服务器名只能是字母、数字、`_`、`-`（它要进工具名）；`read_only` / `outward` 写了 `tools`
  白名单之外的名字是警告；声明了 `outward` 却没有渠道配 `home_chat` 也是警告（确认卡投不到人）。
- `outward`（2026-10-29）：原名或带 `*` 的模式，任一匹配就算对外。同 `read_only`，只信操作者的声明，
  不信服务器自报。codemode 脚本里在无人值守的 Run 中调它直接被拒，要到顶层调；所以无人值守的 Run 把
  `codemode` 暴露的对外工具也声明给模型（`docs/confirm.md` §7）。

### 2.1 OAuth（2026-10-14）

```toml
[mcp.servers.devops-mcp-prod]
url   = "https://devops-mcp-mdw.shoplazza.site/mcp"
oauth = true                           # 与 bearer_token_env 只能写一个

[mcp.servers.gmail]                    # 不支持动态注册的：用自己登记的客户端（2026-12-29）
url                     = "https://gmailmcp.googleapis.com/mcp/v1self"
oauth                   = true
oauth_client_id         = "….apps.googleusercontent.com"
oauth_client_secret_env = "GOOGLE_MCP_CLIENT_SECRET"   # .env 里的变量名；公开客户端可以不写
oauth_scopes            = ["https://www.googleapis.com/auth/gmail.readonly"]   # 省略 = 服务器声明的全部
```

- `komo auth mcp login <name>`：**不经 Gateway**（同 `komo auth codex login`），在本机发现授权
  服务器（RFC 9728 / 8414）→ 动态注册客户端（RFC 7591，`client_name = "komo"`）→ 打开浏览器走
  授权码 + PKCE → 回调只听 `127.0.0.1` 的一个随机端口（5 分钟超时，`/callback` 以外的路径回 404）
  → 换 token。`client_id` 与 token 写进 `<数据目录>/mcp/<name>/credentials.json`（临时文件 +
  rename，0600），不进 `.env`。不用重启 Gateway（§2.2）。
- **网页里登录**（2026-11-14，未对真实授权服务器实测）：Gateway 跑在远程机器上、操作者只用网页时，上面本机随机端口的回调回不来。
  `POST /v1/mcp/{name}/oauth/start`（登录之后）在 Gateway 里做同一套发现 + 动态注册 + PKCE（`mcp_auth::begin_session`，与命令行共用），
  回 `{ "authorization_url" }`，浏览器去授权；授权服务器跳回 `<[auth.oidc] public_url>/v1/mcp/{name}/oauth/callback`，
  Gateway 按 `state` 找回等着的会话（内存、10 分钟、用一次）、换 token，
  写进**同一份**凭证文件，再后台重连这台服务器。
  回调是公开路由、自己认人（2026-11-17 修订）：要求是这台 Gateway 的登录用户，但**不要求是发起它的那条凭据**——桌面端用设备令牌发起、
  再打开系统浏览器，回调带的是网页会话；没登录就 303 去 `/auth/login?next=<回调地址>`，登录完回来，state 这时还没被取走。
  拿到授权地址的外人能在授权服务器上用自己的账号授权，但过不了这里的登录，换不成 token。原先绑定「发起的那条凭据」
  挡不住任何登录用户自己完成回调（凭证整台 Gateway 共用），却把桌面端到浏览器的交接挡死了，所以去掉。要有公开地址（`public_url`），没有就 400；服务器名只认字母、数字、`-`、`_`、`.`。
  网页的「连接」里「登录」按钮调 start、跳到返回的地址即可；没有公开地址的本机用法仍是 `komo auth mcp login`。
  授权服务器那边登记的回调是动态注册时带上的 `<public_url>/v1/mcp/{name}/oauth/callback`，无需操作者手填。
  注册时的 `application_type` 看回调（2026-12-22）：本机回调报 `native`，公开地址报 `web`；按 OIDC 核对的授权服务器
  会拒掉两者对不上的注册，以前网页登录也报 `native`。
- **预先登记的客户端**（2026-12-29）：Google、Slack 的授权服务器没有动态注册。写了 `oauth_client_id` 就跳过注册；
  secret 登录和刷新时都要带，只从 `.env` 取，不进凭证文件。发往 `accounts.google.com` 的授权地址另带
  `access_type=offline` 与 `prompt=consent`，否则拿不到 refresh token，每小时要重新登录。
  换 secret 要先在保险库里改值、再动这台服务器的配置（或重启）：配置没变的服务器不会重新取 secret。
- 登录与刷新的请求不连解析到内网或保留地址的授权服务器（规则照 rmcp）。例外是 fake-ip DNS 的 `198.18.0.0/15`
  （2026-12-29）：本机代理开了 fake-ip 时公网域名都解析到这一段，rmcp 自带的客户端会全拒掉且没有开关，所以换成
  `komo-tools/src/mcp_oauth_http.rs`。只放行域名解析出来的，URL 里直接写这种地址的仍拒。
- `komo auth mcp status`：每个 `oauth = true` 的服务器一行——登录与否、过期时间、能否自动刷新；
  不打印 token。
- Gateway 连接时用这份文件装 rmcp 的 `AuthorizationManager`（`FileCredentialStore`，
  `komo-tools/src/mcp_auth.rs`）；没登录过就记 warn、这台服务器等登录（§2.2），报错指名要跑的命令。
  取用与刷新交给 rmcp：每次请求从文件取 token，快过期时用 refresh token 换新并写回；服务器拒绝
  token 时静默刷新重试一次。服务器不发 refresh token 时，过期后要重新 `login`。

### 2.2 登录后不用重启（2026-10-16，照 pi）

照 pi 的 `McpServerConnection`（`packages/coding-agent/src/extensions/mcp/runtime.ts`）：每台配置过的
服务器一个连接对象（`McpConnection`，全部放在 `McpHub` 里），Gateway 整个生命周期都在；连没连上是它
的状态，不是"有没有这个对象"。以前启动时被 401 拒了就整台跳过、工具一个不挂，登录之后只能重启。

- **状态**：已连上 / 等登录 / 连不上。只有 `oauth = true` 的服务器会进"等登录"；bearer token 在
  `.env` 里，改它走配置。断开不单列：会话自己报已关闭，下一次调用时重连（pi 的 `getClient`）。
- **进"等登录"时记下凭证文件此刻的内容**（pi 的 `tokensAtSignIn`）。**每条 Run 受理之前**比一次
  （pi 在每个 turn 开始时）：文件变了 = 有人跑过 `komo auth mcp login`，当场重连；连上了就把工具追加
  进执行器的工具目录，这条 Run 的能力面里就有它们。没人登录时只是读一下文件。
- **工具目录追加与撤销**：挂着的名字不换（`ToolExecutor::install`）；只有服务器从配置删掉或改了配置
  时才撤（`ToolExecutor::withdraw`，§2.3）。已经受理的 Run 能力面已冻结；新名字从下一条 Run 起才进来。
- **运行中凭证被拒**（401，或 token 过期又刷新不了）：这台服务器转成"等登录"，这次调用报
  `failed`，正文指名 `komo auth mcp login <name>`。401 说明服务器没处理这个请求，所以判"没执行"、
  不判"结果不明"；**也不在登录后自动重试**（照 pi），要不要再调由模型决定。之后登录了，下一次调用
  （或下一条 Run 受理时）重连。
- **服务器段（现在是 `services` 段，2026-12-10）**：系统提示每个服务一行（名字 + 一句简介），一个 head 内钉住不换；会话中途清单变了，下一轮补一条 host 提示列现在的清单，不改前缀（`docs/codemode.md` §6）。签名在脚本里用 `api("<服务>")` 查。下面写的是 lean 之前的做法，保留作历史：新连上的服务器从下一条 Run 起出现在系统提示里，这个会话的前缀缓存因此失效一次（同
  skills 目录变了）。instructions 只记第一次连上时的，重连不换，免得摘要在会话中途变样。pi 是往对话
  末尾追加新的服务器段，komo 暂不做（§6）。
- **第一次没连上的后台重连**（2026-10-21）：启动或热重载新加时"连不上"（不是登录问题，比如网络断了、
  命令不存在、本机代理比 Gateway 晚起来）的服务器，**后台**隔一阵再连：5 秒起每次翻倍，至多每 60 秒
  一次（`RETRY_FIRST` / `RETRY_MAX`），直到连上、要登录或从配置删掉；同一个原因只 warn 第一次，之后
  记 debug。连上了，工具在下一条 Run 受理时挂进来，同登录后连上的一样。Run 受理时仍不重试——每条 Run
  都去连一台坏掉的服务器，会让受理平白多等一个握手超时。以前没有这一条：它的工具没挂上、没人调得到，
  "下一次用到时再连"永远不会发生，只能 `komo gateway restart`（实测：magpie 代理晚 13 分钟起来，
  devops-mcp-prod 与 cloudflare 一直不可用）。配置一字未改的 `komo config reload` 仍不重连它，也不需要。
  连上过、后来断了的不走这条：工具已经挂着，调用时自己重连。
- 实现：`komo-tools/src/mcp.rs`（`McpHub` / `McpConnection`）、`GatewayState::refresh_mcp`。

### 2.3 改 `[mcp.servers]` 热重载即生效（2026-10-17，照 pi）

照 pi 的 `mcp_servers_change`（`packages/coding-agent/src/extensions/mcp/index.ts`）。配置重载（文件
mtime、`komo config reload`、`SIGHUP`）的变化键有 `mcp` / `mcp.*` 时，`McpHub::reconcile` 按服务器名
比对新旧配置：

- **新增**：建 `McpConnection`，**后台**连（pi 的 `session_start` 不 await 连接），重载不等握手。
- **删除**：从 hub 拿掉，它的工具从执行器目录撤掉（pi 的 `hideTools`，`ToolExecutor::withdraw`），连接断开。
- **修改**（`McpServerConfig` 不相等）：**先删后加**，同 pi 对配置变了的服务器的处理——旧工具撤掉、
  旧连接断开，新连接用新配置后台连上，工具在下一条 Run 受理时重新挂上。
- 配置没变的服务器原样留着，连接不动。校验不过的配置整份不装（`docs/komo_bot.md` §3 第 1 步），
  服务器一台也不动。
- 增删之后接着重渲 skills 目录行：`requires_tools` 按撤完 / 挂上之后的工具名门控。
- `komo config reload` 的回应多一段 `mcp`：每台服务器此刻的状态（连接中 / 已连上 / 要登录 / 失败）。
  因为不等握手，刚加的、刚改的多半是"连接中"。

**受理 Run 时**（照 pi 的 `waitForDirectServers`）：只等还在连、而且有工具挂得上（不全是 `hidden`）的
服务器，上限 10 秒（pi 的 `startupWaitMs` 默认值），从这台服务器开始连时算起——挂住的服务器至多拖慢这
一段，之后的 Run 不再等它。超时不阻塞受理，这条 Run 先不带它的工具。pi 只等直出的服务器，因为它的脚本
侧调用时才按名字找服务器；komo 的能力面受理时按名字冻结，没挂上的工具这条 Run 从头到尾调不到，所以只
在 codemode 里调的服务器也等（2026-10-17 随 §2.4 改）。

**对在跑的 Run 的影响**（komo 比 pi 多的一条：pi 只在空闲时重载，komo 多会话并发，重载时总可能有 Run
在跑）：

- 能力面受理时已冻结，不因重载变化。撤掉的工具不再出现在之后的模型请求的 schema 里。
- **正在执行的那一次 MCP 调用不被掐断**：它握着自己那份会话（`Arc<McpServer>`），hub 放掉它的那份后，
  调用照常返回；最后一个引用释放时 stdio 子进程才退。改了配置时也一样，旧子进程与新子进程短暂并存。
- 之后再调已删除 / 改了配置的服务器的工具（顶层调用或 codemode 子调用）：拿到一句工具错误——"MCP 服务器
  X 已从配置移除，它的工具不能再调"，或"配置改了，正在重连；连上后从下一条 Run 起可用"。不执行、不
  panic、不停下来问人；同名工具重新挂上之后又调得到。

实现：`McpHub::reconcile` / `wait_for_startup`、`McpConnection::close`、`ToolExecutor::withdraw`、
`GatewayState::reconcile_mcp`、`komo-gateway/src/reload.rs` 的 `apply`。

### 2.4 启动不等握手（2026-10-17，照 pi）

以前 `build_tools` 等每台服务器握手完（每台最多 30 秒）才往下走：一台卡住的服务器让整个 Gateway 晚最多
30 秒就绪，这段时间各渠道都收不到消息。现在同热重载新加的服务器一样（pi 的 `session_start` 不 await
连接）：

- **启动**：`McpHub::start` 建好每台的连接对象、各自后台连，立刻返回；`build_tools` 一个 MCP 工具也不挂。
  刚起来的服务器状态是"连接中"。
- **第一条 Run 受理时**挂工具：`GatewayState::refresh_mcp` 先按 §2.3 的规则等（至多开始连之后 10 秒），
  再把连上的工具挂进目录、重渲 skills 目录行。不另写一条路。正常服务器握手只要百来毫秒，第一条 Run 基本
  不用等。
- **被接续的 Run**（Gateway 重启后从账本里接着跑的）不经过受理：它冻结的能力面里可能有 `mcp__memos__*`
  这类名字，而那台服务器此刻还在连、执行器目录里还没有这个工具。执行器认出"这个名字属于一台还在连的
  服务器"时先等它（`ToolExecutor::await_mcp` → `McpHub::await_tools`，同一个 10 秒上限），连上了挂工具
  再执行；到点没连上、连接失败、要登录的，报一句指名服务器的工具错误（"MCP 服务器 X 还没连上（等了 10
  秒）…"/"MCP 服务器 X 连接失败（原因）…"），**不再是"没有名为…的工具"**。Run 照常往下走，不停下来
  问人。覆盖三处：装配这一段的 schema 时（`segment`，接续的 Run 的 schema 与服务器段才与受理时一样）、
  顶层调用（`begin`）、codemode 子调用（`durable_nested_call`；脚本的发现目录装配前也先等一次）。
- **怎么认归属**：工具还没 `tools/list` 之前只有名字可用。冻结的能力面（`AgentSurface`）只存名字、不存
  来源，所以按命名规则认：`mcp__<server>__<tool>`，`<server>` 照 `tool_name` 的规则换掉特殊字符后比前缀。
- 名字超过 64 个字符，或换掉特殊字符之后与已挂的工具撞名（`a.b` 与 `a_b`、别的服务器）：截断并接
  `_<8 位 hash>`（`hashed_tool_name`，hash 只看服务器原名与工具原名，跨重启、跨版本不变），工具不再被跳过。
  撞名时谁拿到不带后缀的名字取决于挂的先后（同 pi-mcp）。
  服务器名里可以有 `__`，一个名字可能被不止一台认领，几台一起等。认不出服务器的名字（不是 MCP 的、
  服务器已从配置删掉的）照旧报"没有这个工具"；服务器连上了却没列出这个工具的，同理。
- 受理时那次"等登录的凭证变了没有"（`McpHub::refresh`）**不等正在连的服务器**：它握着连接锁，等它会把
  受理拖到握手超时（30 秒）而不是上面的 10 秒。锁被占着就跳过，下一条 Run 再比。
- 这里的等待**不重连**：第一次连接已经有了结果（失败）的服务器当场报原因，同 §2.2 "启动时连不上的服务器
  Run 受理时不重试、只在后台重连"一个口径；后台重连正握着连接锁时报"正在重连"。

不做"第一次调用才起子进程"的完全懒加载：直出工具的 schema 受理时就要知道。

### 2.5 手动重连：`komo mcp reconnect`（2026-10-21）

后台重连（§2.2）至多隔 60 秒才连一次；连上过的服务器断了也要等下一次调用才发现。人知道服务器刚好了
（本机代理刚重启、刚换了上游）时不该等，也不该为此重启 Gateway。

- `komo mcp reconnect [SERVER...]` → `POST /v1/mcp/reconnect {"servers": [...]}`，空 = 全部配置过的服务器。
  点了配置里没有的名字 400，一台也不动。
- 每台**不管此刻什么状态**都断开重连一次（`McpConnection::reconnect`，拿连接锁，正在连的那次连完再连），
  几台一起连，**等握手**（每台至多 30 秒）后交回各自的状态——与热重载不同，人手动敲的命令要当场看到连没连上。
- 连着的会话换掉：在途调用握着旧的那份，返回之后才断开（同 §2.3）。工具名照旧挂着，不撤；重连后新列出来
  的工具挂进执行器，从下一条 Run 起可用（`GatewayState::reconnect_mcp`），并重渲 skills 目录行。
- 要登录的服务器重连之后还是"要登录"，提示照旧指向 `komo auth mcp login`。没连上的同第一次没连上一样后台
  隔一阵再连（§2.2）；同一台同一时刻只有一个后台重连在跑。
- instructions 仍只记第一次连上时的（§2.2），重连不换。

### 2.6 查看：`GET /v1/mcp`（2026-10-30）

Web 设置页要一张服务器表，而不是"点重连才看得到状态"。`GET /v1/mcp` 读 `McpHub` 此刻的状态，**不等握手、
不重连**（`McpHub::views`）：每台的状态与原因、传输方式、是否 OAuth、`description`、服务器级 exposure，和
最近一次握手列出、按 `tools` 挑过的工具（每个的实际 exposure、`outward`、`read_only`）。工具清单在
`adopt` 时记下，重连连上时换成新的那份；没连上过就是空的。变量名不返回；命令参数与 URL 在
2026-11-14 起作为 `endpoint` 返回（URL 去掉账号与查询串），见 §2.8（`docs/komo_bot.md` §3「Web 看 MCP 服务器与向量模型」）。

**连不上的原因**（2026-12-30，`komo-tools/src/mcp_issue.rs`）：`failed` 时多一个 `issue`——`kind`（缺密钥、程序起不来、到不了、
超时、403、别的 HTTP 错误、凭证用不了、其他）、`status`、`reason`（服务方或系统的原话，至多 400 字）、`link`（原话里第一个 https 链接）。
网页按 `kind` 用界面语言说原因和下一步，原话另起一行；`detail` 是同一件事的一句中文，给命令行和模型。rmcp 的类型名、整段响应正文
都不往外给。
- **403 却没说原因**：Google 的 API 没启用时，`tools/list` 的 403 正文是整份工具清单，只有 `tools/call` 才说"没启用，去哪里开"。所以
  列工具被 403 又找不到原因时，空着参数调一个工具问（`ask_why_forbidden`）：只碰配置 `read_only` 里点名、又没关掉的，至多 3 个，每个
  5 秒；没有这样的工具就不调，照实说没给原因。
- **登录发不起来**（`POST /v1/mcp/{name}/oauth/start`）：正文是最外层的话加最底层的原因，网页原样显示，不再换成"Gateway 出错了"。
- 测试：`komo-gateway/tests/mcp/issue.rs`、`mcp_issue::tests`、`apps/client/src/features/settings/mcp-issue.test.ts`。

### 2.7 手动断开：`POST /v1/mcp/disconnect`（2026-10-30）

设置页的服务器详情里"断开连接"。请求同重连（`{"servers": [...]}`，空 = 全部；名字不在配置里 400，一台也不动），交回断开后的状态。断开 = 放掉会话（stdio 子进程在最后一个在途调用返回后退出），停在新状态 `disconnected`：后台不再隔一阵重连，调用也不当场重连，直接报"已手动断开，这次调用没有执行"并指出怎么重连。工具名照旧挂着（下一条 Run 还看得见，调了得到那句原因），不撤下——撤下要动已受理 Run 的工具面。重连（`POST /v1/mcp/reconnect` 或 `komo mcp reconnect`）把它带回正常的连接流程。只在内存里，不写配置：Gateway 重启、或配置重载换掉这台服务器后照常连上；要长期不用用 §2.8 的持久关闭（`enabled = false`）。`McpServerState` 多一个 `disconnected`（CLI 的 `komo mcp` 列表写"已断开"）。测试 `mcp::tests::disconnect_stays_down_until_reconnected`。

### 2.8 持久关闭与逐个工具开关（2026-11-14，设置页，`docs/redesign.md` P10）

`disconnect`（§2.7）只管到重启。设置页要的是**持久**的两层开关，都写进 `config.toml`（与别的常用设置同一条路：
`toml_edit` 改原文、与加载同一个校验、原子写、重载；注释与键序保留），不另起存储：

- **整台**：`[mcp.servers.<name>] enabled = false`。关着的服务器**不连接**（`McpConnection` 初始就是
  `Link::Disabled`，没有后台连、没有重试），工具不挂；状态 `disabled`；重启后仍是这样。打开 = 删掉这个键，热重载
  把配置变了的服务器先删后加，后台连，工具连上后从下一条 Run 起可用。关的时候已挂的工具走 §2.3 同一条撤销路径
  （`McpChange::withdrawn`，原因"已在设置里关闭"）：不进之后受理 Run 的工具表与 codemode 的发现函数，也不进系统提示
  的服务器段；已受理的 Run 再调它拿到那句原因，正在执行的那一次照常返回。关着的服务器上 `reconnect` / `disconnect`
  不动它（先在设置里打开）。
- **逐个工具**：`disabled_tools = ["原名", …]`。关着的工具不挂（`McpHub::new_tools` 跳过），已挂的撤掉，**不重连服务器**
  ——热重载比较配置时忽略这一个键（`same_server`），只就地换（`McpConnection::set_disabled_tools`）；重新打开的工具
  从最近一次握手的完整清单（`McpConnection::all`，没按 `tools` 白名单挑过）放回待挂，下一次 `new_tools` 挂回目录。
  兜底：`McpConnection::call` 先看开关，被在途 Run 握着旧句柄的关着的工具也调不了（`NotSent`）。`tools` 白名单决定
  "有哪些"，`disabled_tools` 决定"哪些先关着"；`GET /v1/mcp` 的工具清单含关着的（`enabled = false`），好让设置页还能打开它。
- 接口（不带 `version`：一项开关，重复写无害）：`PUT /v1/mcp/{name}` 体 `{"enabled": bool}`、
  `PUT /v1/mcp/{name}/tools/{tool}` 体 `{"enabled": bool}`，都返回 `McpServersResponse`（写完、重载完的各台此刻的样子）。
  名字不在配置里 404；关一个服务器没列出过的工具 400（还没连上过就没有清单）；开不核对，好清掉服务器已经没有的名字。
  配置文件里 `enabled = true` 与不写等价；`komo config check` 对没写 `enabled` 的旧配置零影响。
- `GET /v1/mcp` 每台多 `enabled`、`endpoint`（stdio 只给程序名（basename，不带参数，参数里可能有令牌），http 是去掉账号与查询串的 URL；设置页说明行用）；
  每个工具多 `enabled`。`McpServerState` 多 `disabled`。
- 被接续的 Run（Gateway 重启后）调到整台关着或单个关着的工具：`await_tools` 给"已在设置里关闭"的原因，不是一句
  "没有这个工具"。

### 2.9 协议版本（2026-12-22）

MCP 2026-07-28 去掉了 `initialize` 握手与会话：版本随每个请求的 `_meta` 走，另有 `server/discover` 报能力与
instructions。只认新协议的服务器会拒掉握手，两种都要会说：

- **HTTP**：先发 `server/discover`（2026-07-28），服务器不认、或 10 秒没回，再退回 `initialize`（请求 2025-11-25）。
  探测算在 30 秒的连接时限里。
- **stdio**：仍只用 `initialize`。旧服务器可能对不认识的方法一声不吭，每次连接都白等 10 秒，正好耗尽 §2.4 的启动等待。
- 注册客户端仍用动态注册。新协议已弃用它、改推 Client ID Metadata Documents，但最早 2027-07-28 之后的版本才移除；
  后者要在公开的 https 地址上托管一份客户端说明，暂不做。

### 2.10 邮箱：Gmail 与 Outlook（2026-12-29，未用真实账号实测）

Gmail 只开到「读信、写草稿」；Outlook 另有发送。

**Gmail** 用 Google 官方的服务器：

1. 在 Google Cloud 控制台的 Personal mode onboarding 建 Web application 客户端，保留 “Use this client for an AI-powered agent”，
   回调填 `<public_url>/v1/mcp/gmail/oauth/callback`。
2. `.env` 写 `GOOGLE_MCP_CLIENT_SECRET`，再加配置，然后在网页「连接」里点登录：

```toml
[mcp.servers.gmail]
url                     = "https://gmailmcp.googleapis.com/mcp/v1self"
oauth                   = true
oauth_client_id         = "….apps.googleusercontent.com"
oauth_client_secret_env = "GOOGLE_MCP_CLIENT_SECRET"
oauth_scopes            = ["https://www.googleapis.com/auth/gmail.readonly", "https://www.googleapis.com/auth/gmail.compose"]
tools                   = ["search_threads", "get_thread", "get_message", "list_labels", "list_drafts", "get_draft", "create_draft", "update_draft"]
read_only               = ["search_threads", "get_thread", "get_message", "list_labels", "list_drafts", "get_draft"]
description             = "Gmail：搜索、读信、写草稿（不能发送）"
```

`/mcp/v1self` 给不支持 elicitation 的客户端用，没有发送、回复、转发三个工具；`/mcp/v1` 有，但要客户端能弹确认表单，
komo 没有（§6）。`gmail.compose` 本身允许发送，限制来自端点与 `tools`，不来自权限。

**Outlook** 用 komo 自带的服务器（`builtin = "outlook"`，在 Gateway 进程内跑，直接调 Microsoft Graph，代码在
`komo-tools/src/outlook/`）。微软官方的 Work IQ MCP 只收工作 / 学校账号，要管理员同意并按量付费，所以没用它。它走
`[mcp.servers]` 而不是内置工具：基础工具只有六个（`docs/komo_bot.md` §4），外部服务一律从 MCP 接进来，只读、对外、
恢复方式也就都沿用现成的规则。

1. 在 Microsoft Entra 登记一个应用：账号类型按要登录的账号选（个人账号选 “Personal accounts only”）。Authentication 里
   加平台 **Mobile and desktop applications**，自定义回调填 `<public_url>/v1/mcp/outlook/oauth/callback`（`outlook` 是
   配置里的名字，大小写要一致）。记下 Application (client) ID，它不是秘密。
2. 加配置（热重载即生效），然后在网页「连接」里点登录：

```toml
[mcp.servers.outlook]
builtin         = "outlook"
oauth_client_id = "<Application (client) ID>"
read_only       = ["list_messages", "search_messages", "get_message"]
outward         = ["send_draft"]    # 必须写：无人值守的 Run 不许直接发信（docs/confirm.md）
description     = "Outlook 邮箱：搜索、读信、写草稿、发送"
```

- 工作账号加 `oauth_tenant = "<租户 ID>"`（默认 `consumers`，即个人账号），可能要管理员同意。
- 平台类型决定要不要 secret：上面那种是公开客户端，不能带 secret，靠 PKCE。登记成 **Web** 平台的必须带，写
  `oauth_client_secret_env`，值放 `.env`，最长 24 个月要换一次。别选 SPA：它的 refresh token 24 小时就过期。
- 登录走的是 §2.1 的两个接口（`/v1/mcp/{name}/oauth/start` 与回调），流程自己实现：微软不是 MCP 授权服务器，
  没有 rmcp 要的那套发现文档。没有命令行登录，`komo auth mcp login outlook` 会指回网页。
- 工具：`list_messages`、`search_messages`、`get_message`、`create_draft`、`create_reply_draft`、`update_draft`、`send_draft`。
  权限只要 `Mail.ReadWrite` 与 `Mail.Send`。没有删除、移动、标记已读和附件上传 / 下载（`get_message` 只列附件名）。
- **发信只有 `send_draft` 一个口子**，收草稿 ID。发之前先核对它还是草稿，所以同一封重复调用不会再发一次。
  有人值守时 komo 不拦：“给用户看过再发”写在工具说明里，靠模型遵守。想让发送完全由自己点，把它写进 `disabled_tools`。
- 写请求发出去却没收到明确答复（断线、5xx）时回协议级错误，komo 按“结果不明”交给模型（§4），不当普通失败。
- 凭证与其他 MCP 服务器放在一起（§2.1，0600），只存 refresh token；access token 只在内存里。每次刷新都换新的
  refresh token，90 天没用过才要重新登录。登录失效时这台服务器变回“要登录”，这次调用判失败（没有执行）。
  换了客户端 ID 或租户，旧登录不算数，要重新登录。

邮件正文是外部内容，可能夹带给模型的指令。Gmail 那边默认不给发送、Outlook 这边把 `send_draft` 列为对外，都是为了这个。

## 3. 暴露方式（2026-10-14，照 pi）

MCP 工具默认**不声明给模型**，只在 codemode 脚本里调：一台服务器几十个工具的 schema 每次请求都带，
大半用不上（实测 devops-mcp-prod 38 个工具、schema 约 39K 字符）。照 pi 的 `exposure`：

| 值 | 模型 schema | codemode 脚本 | 用途 |
|---|---|---|---|
| `codemode`（默认） | 不声明 | 能调；脚本用 `api("<服务>")` / `api({ query })` 查签名（旧的 `searchTools` / `describeTool` / `describeNamespace` / `ALL_TOOLS` 及 snake_case 别名照旧） | 一般的服务器 |
| `direct` | 像内置工具一样声明 | 能调 | 工具少、几乎每次都用 |
| `hidden` | — | — | 不挂（不进工具目录，能力面里也就没有） |

- `tool_exposure` 按工具覆盖：键是服务器上的工具原名，或带 `*` 的模式。原名优先；模式之间**字面部分
  最长的赢**（一样长按键的字典序）。pi 是"第一条匹配的赢"，靠 JSON 键序；TOML 表读进来不保序，所以改成
  最具体的赢。没匹配上任何工具的键在连接时记 warn。没有 pi 的 `deferred`：komo 没有 `tool_search`。
- **隐藏 schema 不等于撤权。** `codemode` 的工具仍在 Run 的能力面里（`AgentSurface` 不变），codemode
  子调用照常按能力面核对；顶层发来的同名调用（升级前的续跑、模型凭记忆拼出名字）也照常执行——
  它本来就在能力面里，没有越权，旧会话的历史与恢复也不用改。`tool://` 按能力面答，读得到它们。
- **系统提示的服务器段**（已由 `services` 段取代，见上；以下是旧做法）（主 Agent 与子代理都有）：能力面里有 `codemode` 工具、而且这次调得到
  codemode（Profile 给了）时，每台服务器一行 `- mcp__<server>：<摘要>`。摘要是配置的
  `description`，没写就是服务器 instructions 的**第一行**（pi 的 `serverSummary`）。整段 4096 字、每台
  250 字封顶：先缩短摘要，名字都放不下时后面的只计数。codemode 调不到时这段不出现——说了"在脚本里
  调"也调不到。内容只取决于能力面与连上过的服务器：同一条 Run 里不变；登录后才连上的服务器从下一条
  Run 起多出一行（§2.2），此外 Gateway 不重启就不变，不破坏前缀缓存。
- **instructions 全文不进任何提示**（照 pi）：握手时服务器交回的 `instructions` 是外部文本，只在脚本里
  `api("<server>")`（第一句做注释）或 `describeNamespace("<server>")`（全文，亦兼容 `describe_namespace`）读得到；系统提示的 `services` 段没配 `description` 时只取它的第一行作简介。
- codemode 调不到（Profile 没给它）时**不自动改成直接声明**（照 pi）：这些工具这次调不到，要直接
  调就把那台服务器写成 `exposure = "direct"`。（2026-10-15 之前"沙箱自检没过"也会让 codemode 不挂、启动时 warn
  列出被搁浅的工具；djs 及此前 Monty 都没有自检，这一条随之没了。）

脚本里的发现函数在 worker 里本地做完，不经宿主、不进 journal（`docs/codemode.md` §6）。

## 4. 只读与恢复

计划是 `Operation::McpCall { server, tool, read_only }`。`read_only` 来自**操作者**的
`read_only` 列表，不信服务器自报的 `readOnlyHint`：自称安全的东西决定不了恢复方式。调用一律
执行（2026-10-11 起没有 Policy 与审批，原来 strict 下的 `mcp-call` Ask 与 `policy.toml` 里的
按工具免问一并删掉）；`read_only` 只决定恢复方式：

| | 恢复（顶层调用与 codemode 子调用同一条准则） |
|---|---|
| `read_only` 里的工具 | `SafeReread`，`McpTool::replay` 也是 safe：重启后重读一次 |
| 其余 | `NoSafeRecovery`：重启后不重跑，中断结果交给模型判断（`docs/komo_bot.md` §8.6） |

codemode 脚本里两类都能调（2026-10-13 起；之前只放行 `read_only` 里的）：子调用逐次记进
journal，已交付的写结果原样接回，不会重做（`docs/codemode.md` §5、§7）。

调用失败：只读工具当普通失败；其余工具在传输层断掉时报"结果不明"（`ToolError::Uncertain`）
——请求可能已经到了服务器。超时由执行器的 `call_timeout` 兜底。

## 5. 结果

- 模型看到的正文：文本块原样；认得出的图片随结果附上（超过上限先缩小，见 `komo_tools::images`），
  其余图片 / 音频只留一句说明（不把 base64 塞进上下文）；内嵌资源照 pi-mcp 的 `toMcpModelContent`：
  文本资源给文本，二进制里的图片附上、文本类型（`text/*`、JSON、`+xml`）解成文本、其余只说 URI / 类型 /
  大小；资源链接给出 URI、名字、类型、大小与说明；一段文本都没有时用 `structuredContent` 的 JSON。超长时照常由投影截头尾、给
  `artifact://` 引用（§8.3）。
- 完整的 `CallToolResult`（含 `structuredContent`、`isError`）存进 `output.json` 的 `result`。
- `isError: true` → `tool.result` 状态 `failed`，正文照常交给模型。

## 6. 不做的（首版）

- （OAuth 原在此列，2026-10-14 落地，见 §2.1。）客户端凭证（client credentials）、
  企业托管授权等其他 OAuth 流程仍不做。
- （断线重连原在此列，2026-10-16 落地：断了的下一次调用时重连，见 §2.2。）
- （热加载原在此列，2026-10-17 落地：增删改服务器热重载即生效，见 §2.3。）
- `resources` / `prompts` / 采样（sampling）/ elicitation：只用 tools。
- `deferred` 暴露（先搜再声明，pi 的 `tool_search`）：默认的 `codemode` 已经不把 schema 塞进上下文，
  而且声明从头到尾不变。tool_search 每加载一次就改一次工具声明：pi 靠 provider 原生的对话中途追加
  （Anthropic `inline-tools` beta 的 `tool_addition` + 一个 `defer_loading` 占位工具；Responses 的
  `additional_tools` 或客户端 `tool_search_call/output`）保住前缀缓存，Chat Completions 退回顶部完整
  列表、整段失效。komo 三个适配器都只会发顶部完整列表，做之前要先逐个 provider 接中途追加并实测
  `cache_read`（中转站是否转发 beta 未验证）。2026-10-14 决定暂不做。
- 服务器段变化后在对话末尾追加新的一段（pi 的做法）：komo 的段只在登录后才连上的服务器出现时变一次
  （§2.2），直接换系统提示，代价是那个会话的前缀缓存失效一次。

## 7. 验收

- `komo-gateway/tests/mcp`（真 Gateway + `tests/mcp/server.py` 这个真 stdio 服务器）：
  子进程只拿到声明的变量；有副作用的工具只执行一次；起不来的
  服务器不影响别的；默认 `codemode` 时 schema 里没有 `mcp__*`、系统提示有服务器那一行（只取
  instructions 第一行），脚本里 `describe_namespace` 拿得到全文、`search_tools` 用中文搜得到、调用只
  执行一次；`direct` 进 schema、`hidden` 不挂、只剩直出工具时不出服务器段。
- `komo-gateway/tests/mcp` 的 OAuth 两条（`tests/mcp/oauth_server.py`：真 HTTP 服务器，带 RFC 8414 /
  9728 发现端点，只认文件里写的 bearer token）：
  `logging_in_after_start_mounts_the_tools_on_the_next_run`（启动时没登录、工具不在；写进凭证后同一台
  Gateway 的下一条 Run 调得到，服务器执行一次）、
  `a_rejected_token_asks_for_login_and_the_next_login_reconnects`（服务器换 token 后调用记 `failed`、
  正文指名 `komo auth mcp login secure`、服务器没执行；重新登录后下一条 Run 调通）。
- `komo-tools`：`mcp::tests` 的 `an_http_server_without_the_handshake_connects`（只认 2026-07-28 的服务器）、
  `an_http_server_with_only_the_handshake_still_connects`（只认旧握手的，探测后退回）（§2.9）；
  `mcp_auth::tests::a_local_callback_registers_as_native_and_a_public_one_as_web`（§2.1）。`oauth_server.py` 的注册端点
  也按这条规矩拒。
- 预先登记的客户端（§2.1）：`komo-gateway/tests/mcp` 的 `a_registered_client_logs_in_and_refreshes_with_its_secret`、
  `komo-app` 的 `a_registered_oauth_client_loads_and_needs_oauth_and_an_id`、
  `mcp_auth::tests::only_google_is_asked_for_offline_access`。
- Outlook（§2.10）：`komo-tools` 的 `outlook::tests`（假的登录服务与 Graph：PKCE 与 0600、secret 可有可无、token 复用与轮换、
  回复草稿保留引文、`sending_the_same_draft_twice_sends_it_once`、
  `over_mcp_a_refused_send_and_an_unclear_send_are_told_apart`）；`komo-gateway/tests/mcp` 的
  `outlook_connects_by_web_sign_in_and_asks_again_when_the_sign_in_dies`（真 Gateway：网页登录、调通、失效、重新登录）；
  `komo-app` 的 `the_builtin_outlook_server_needs_only_a_client_id`。
- `komo-gateway/tests/mcp` 的热重载四条（§2.3）：`a_server_added_by_reload_is_seen_by_the_next_run`、
  `a_server_removed_by_reload_is_gone_for_the_next_run`、`a_running_run_is_told_the_server_was_removed`
  （在跑的 Run 停在 `gate` 上时删掉服务器，之后再调拿到"已从配置移除"、Run 照常完成）、
  `an_invalid_mcp_reload_leaves_the_servers_alone`。
- `komo-gateway/tests/mcp` 的启动三条（§2.4）：`a_stuck_server_does_not_delay_startup`（一台握手永远不回
  的服务器下 Gateway 5 秒内就绪，第一条 Run 的 schema 里有正常服务器的工具并调通）、
  `a_resumed_run_waits_for_its_mcp_server`（`Fault::BeforeStartRun` 造出受理过、没开跑的 Run，重启时服务器
  握手前睡 2 秒：顶层调用与脚本里的调用都等它连上再调通）、
  `a_resumed_run_is_told_why_its_mcp_server_is_missing`（重启后命令不存在：两处都报"MCP 服务器 demo 连接
  失败"，Run 照常完成、不问人）。
- `komo-runtime`：`mcp::tests` 的 `start_returns_without_waiting_for_a_stuck_server`、
  `await_tools_waits_for_the_owner_and_explains_the_rest`、`a_tool_name_is_claimed_by_its_server_prefix`、
  `a_call_to_a_tool_not_yet_mounted_waits_for_its_server`（执行器顶层调用先等服务器再调通）。
- `komo-runtime`：`mcp::tests` 的 `reconcile_*`（增、删、改）与
  `removing_a_server_lets_the_call_in_flight_finish` / `changing_a_server_lets_the_call_in_flight_finish`
  （在途调用照常返回，子进程活到它返回之后才退）；
  `executor::tests::a_withdrawn_tool_says_why_and_comes_back_when_reinstalled`。
- `komo-kernel`：`protocol::config::tests`（`tool_exposure` 原名 > 最具体模式 > 服务器默认，`*` 匹配；
  `mcp_changes_are_not_start_only`）。
- `komo-agent`：`prompt::tests`（服务器段每台一行、摘要取法、主 / 子代理都有、预算内截断与计数）。
- `komo-runtime`：`executor::tests::codemode_only_tools_stay_callable_but_out_of_the_schema`、
  `config::tests::mcp_exposure_defaults_to_codemode_and_loads_overrides`。
- `komo-runtime`：`mcp::tests`（命名、白名单）、`config::tests`（解析、`command`/`url` 互斥）、
  `config::validate::tests`（服务器名、`read_only` 越界）。
- `komo-runtime`：`mcp_auth::tests`（回调跳过别的路径、`error=` 回调报错不换码、凭证文件往返与
  0600、status 不带 token）、`config::tests::an_oauth_mcp_server_loads_and_refuses_a_bearer_token_beside_it`。
- （`komo-kernel` 的 `policy::defaults::tests::mcp_reads_pass_and_other_mcp_calls_ask_under_strict`
  随 Policy 于 2026-10-11 删除。）

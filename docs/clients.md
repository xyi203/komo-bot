# 客户端：网页、手机

> 状态：部分实施。草案（2026-11-01）；**C0 已实现（2026-11-02，§6.1）、C1 已实现（2026-11-03，§6.2）**，C2（桌面 App）做过、2026-12-30 删除（§4），C3（远程访问、PWA 与 Web Push）、C4 未做；**2026-11-14 起登录改成 OIDC（服务端已做、未对真实提供方实测，§9），D6 与「设备配对」按 §9 为准**。已由操作者拍板的有三条：前端栈用 TanStack Start、macOS 用 Electron、网页由 Gateway 托管
> （借鉴 Hermes Agent 与 DeepSeek Harness，见 §7）；2026-11-02 补拍板：新版界面要多语言，语言偏好只存在各端（D9）；
> 同日操作者认可按 §2 的建议做 D1–D6、D9（文案表用 Paraglide JS）。D7、D8 仍是建议。
> 取代原路线草案（roadmap-muse，已删除）§4.4"手机端先用飞书，不做原生 App"。界面规格在 [`web.md`](web.md)（C1 起是新版的规格），
> 视觉 token 在 [`DESIGN.md`](../DESIGN.md)。不带文件名的章节号指 [`komo_bot.md`](komo_bot.md)。

## 1. 要解决什么

`apps/web` 曾是 W0 原型（C1 已删除）：约 3500 行原生 JS/CSS，没有构建、没有类型，靠 `serve.mjs` 代理并替浏览器带令牌。要再往外长出
macOS 应用和手机端，需要一套标准的前端栈，以及一份所有端共用的界面代码。

一句话的边界：**所有端共用一份界面代码，都是 Gateway 的 HTTP / SSE 客户端，不持有状态；手机的壳只补联网（登录后直连），不复制界面。** Gateway 仍是唯一打开状态的进程（§3）。

不做的：

- 不用 SSR，也不用 server functions / server routes。生产路径上没有 Node 进程，数据全走 Gateway 的 `/v1/*`。
- 不在各平台重写界面（React Native、Flutter、SwiftUI / Compose 都不用）。
- 本机场景下，令牌不进渲染进程，也不进浏览器 JS（同 `serve.mjs` 的现行做法）。

## 2. 决定

| # | 问题 | 建议 | 理由 |
|---|---|---|---|
| D1 | 前端框架 | **React + TypeScript + Vite + TanStack Start（SPA 模式）**，路由用 TanStack Router 的文件路由，服务端数据用 TanStack Query（已拍板） | SPA 模式构建时只预渲染一个壳 `/_shell.html`，产物全是静态文件。Gateway 能直接装，不需要 Node 服务端 |
| D2 | 组件与样式 | Tailwind CSS v4 + shadcn/ui（Radix 底座），⌘K 用 `cmdk`；DESIGN.md 的 token 原样搬进 `@theme` 的 CSS 变量 | 弹窗、菜单、焦点管理、键盘交互交给 Radix，不再手写；token 不变，视觉不漂移 |
| D3 | 协议类型 | kernel `protocol::http` 生成 TypeScript 类型，提交进仓库，加一条测试确认生成物是最新的 | 前后端字段对不上的错误在编译期暴露。要给 kernel 加 `ts-rs`（放在 feature 后面），需先补 §13.4 的依赖表 |
| D4 | 仓库结构 | 仓库根加 pnpm workspace：`apps/client`（Start SPA）、`packages/protocol`（生成的类型）、`packages/api`（HTTP + SSE 客户端与 Query hooks） | 界面、协议、各端的壳各管一摊。原型 `apps/web` 留到新版对齐后再删（C1 已删） |
| D5 | 网页由谁提供 | Gateway 同源提供 SPA 产物：`/v1/*` 是 API，其余路径先找静态文件，找不到回落 `_shell.html`（已拍板，同 Hermes） | 去掉 `serve.mjs`；浏览器、PWA、手机都只认 Gateway 一个地址（web.md §9 第 1 条）。网页跟 Gateway 一起发布，协议不会错位；同源时 cookie 鉴权可用。不放到 Cloudflare Worker：浏览器反正要连到 Gateway，放在 Worker 上只多一处部署，还会跨域、版本错位 |
| D6 | 浏览器怎么鉴权 | **（2026-11-14 改写，原配对码方案已删，P21）** OIDC 登录换 cookie：网页没登录时跳 `/auth/login`，Gateway 走 OIDC 授权码 + PKCE 到操作者自建的身份提供方，回调里核对允许名单后种 `komo_session`（`HttpOnly; SameSite=Lax`，公开地址是 https 时带 `Secure`），会话落 `aux.db`、重启不掉；`auth` 层认本机令牌 / 设备令牌（Bearer）与这个 cookie；会改东西的 cookie 请求另外核对 `Origin`（同 `Host` 或等于 `public_url` 的源）。**Host 校验**不变：只接受回环地址、监听地址、`[gateway] trusted_hosts` 与 `public_url` 的主机，其余一律 403（同 DeepSeek Harness）。细节见 §9 | `EventSource` 带不了请求头，cookie 能带；`HttpOnly` 让 JS 拿不到；自己不存密码、不做登录失败限制，那是身份提供方的事。Host 校验挡的是 DNS 重绑定：恶意网页把自己的域名改解析到 `127.0.0.1`，就能以"同源"身份读 Gateway 的响应。不需要鉴权的路由（静态文件、`/healthz`、`/auth/*`）照样暴露，所以 `/auth/*` 里不放任何不经校验就能用的东西。校验只负责放行，鉴权仍靠令牌和 cookie |
| D7 | macOS | 不做桌面 App（2026-12-30 删除 Electron 壳，§4） | Komo 只做服务，网页够用 |
| D8 | 手机 | 先做 PWA；要和 Gateway 直连时用 `apps/ios`、`apps/android` 的薄壳（2026-12-27，取代原先的 Capacitor 设想） | 见 §5 |
| D9 | 多语言 | 新版从第一行界面代码起就走文案表，先做 `zh-CN` 与 `en`；文案表用 Paraglide JS（编译期生成带类型的消息函数）。语言偏好**只存在各端**（已拍板）：浏览器与 PWA 存 `localStorage`；没选过就跟系统语言（`zh*` 用中文，其余用英文） | 原型里几百处写死的中文不再搬第二次：C1 迁移一节就抽一节的文案。消息函数带类型，漏翻、键名写错在编译期报错，没用到的文案不进产物。偏好不进 Gateway：语言是看界面的人的事，同一个 Gateway 可以有人用中文、有人用英文；代价是换设备要重选一次 |

## 3. 共用部分

- **`packages/api`**：基于 `fetch` 的请求封装，加上 SSE 订阅。SSE 带提交游标，断开后从游标续上，补齐缺的事件
  （§8 的 SSE 只推已提交的东西，游标就是提交序号）。错误统一成 `ErrorBody`。Query 的 key 按资源组织，SSE 事件到达时
  让对应的 key 失效或直接写进缓存。
- **界面迁移**：按 web.md 的章节逐节搬，行为以 web.md 为准，搬的过程中只修 bug、不加功能。顺序：会话列表与对话流 →
  输入框与右栏 → ⌘K → 设置（模型、配置、环境变量、MCP、渠道、Gateway）→ 待处理 → 记忆、事项、定时。
  每搬完一节，在 web.md 里标出新版的位置。全部对齐后删掉 `apps/web` 和 `serve.mjs`，web.md 改成新版的规格（已做，§6.2）。
- **构建**：`pnpm build` 产出 `apps/client/dist`。Rust 的冷构建不依赖 Node：Gateway 运行时从一个目录读静态文件
  （发布包里的 `web/`，开发时由 `[web] dir` 指过去），不嵌进二进制。发布包多出 `web/` 目录，会碰到 §13.6 的发布约定
  （`release.yml`、`install.sh` 两处一起改）。

- **多语言**（D9）：
  - **翻译范围**：只翻界面自己的文字，包括导航、按钮、提示、空状态、错误说明，以及界面按 key 渲染的东西（介入的答复选项、
    常用设置的说明、状态名）。不翻的有三类：模型的回复、记忆与事项的正文这类用户内容，机器的名字（模型 id、路径、配置键），
    以及 Gateway 原样返回的 `ErrorBody.message`。错误按 `code` 映射成译文，不认识的 `code` 再回落到原文。
  - **术语**：中英对照表跟设计文档走（约定 convention、线索 reference、目标 goal、领域 area、任务会话 task session、
    插话 interjection、待处理 inbox……）。英文取代码里的名字，两种语言里的同一个概念各只有一种说法。
  - **格式**：日期、时间、相对时间、数字和复数都交给 `Intl`，按当前语言渲染，不手拼字符串。
  - **布局**：英文通常比中文长 30%–50%。按钮、标签页、表头不能按中文定宽；迁移每一节都要在两种语言下各看一遍。
  - **检查**：加一条 lint，JSX 里出现中文字面量就报错，防止新写的界面绕过文案表。
  - **不影响的地方**：TUI、CLI 和渠道回执不受这个偏好影响，仍然由 Gateway 决定。原型 `apps/web` 保持只有中文，不补多语言（C1 已删除）。

## 4. 桌面 App（已删除，2026-12-30）

Komo 只做服务，桌面上用浏览器打开网页，或把它装成 PWA。原来的 Electron 壳（`apps/desktop`）、它的打包与自动更新、
以及只有它和 `komo login` 用的设备登录（`/auth/device/*`、`komodev_…` 令牌）一起删除，设计与实施记录见 Git 历史。

## 5. 手机

前提是手机能安全连上 Gateway：

1. **连接**：Gateway 只管监听哪个地址、认哪些令牌，不关心中间怎么走。两种走法都支持：
   - **Tailscale**：Gateway 额外监听 tailnet 地址（新增配置项，默认关）。端到端加密，但每台设备都要装 Tailscale。
   - **Cloudflare Tunnel + Access**：Mac 上跑 `cloudflared`，把本机 Gateway 挂到自己的域名下，由 Access 负责登录。
     不用开端口，任何浏览器都能打开；代价是 Cloudflare 终止 TLS，能看到明文。
   网页默认由 Gateway 托管，所以经隧道打开时仍然同源，D6 的 cookie 照样能用。网页单独发布时（`[web] serve = false`）也是同一个域名：Cloudflare 按路径把 `/v1/*`、`/auth/*`、`/healthz` 分给 Gateway，其余给静态网页，仍是同源、**不做 CORS**（配法见 `docs/deploy.md`，未实测）。

   经反向代理或隧道访问时，Gateway 看不到浏览器实际用的地址，需要两项配置（同 DeepSeek Harness 的 `--public-url` /
   `--trusted-host`）：`[auth.oidc] public_url` 告诉 Gateway 对外地址（OIDC 回调、cookie 的 `Secure`、`Origin` 核对都看它，它的主机自动进 D6 的 Host 校验；2026-11-14 取代原先设想的 `[gateway] public_url`）；
   `trusted_hosts` 仍可再加别的域名。代理要原样转发 `Host`，不要改写成 `127.0.0.1:7777`（改写了也行：`Origin` 另认 `public_url` 的源）。浏览器那一段
   必须是 HTTPS，否则令牌和 cookie 都是明文；cookie 在 `public_url` 是 https 时加 `Secure`。
2. **登录**：手机浏览器、PWA 和 iPhone / 安卓 App（§5.1）都用网页的 OIDC 登录，不另发令牌（原先的设备令牌 2026-12-30 随桌面 App 删除）。
3. **PWA**：manifest、图标、service worker。推送用 Web Push：Gateway 拿 VAPID 密钥直接推，不需要自建推送服务。**服务端 2026-11-14 已做（未编译、未对真实推送服务实测）**：`GET /v1/push/key`、`POST` / `DELETE /v1/push/subscriptions`，订阅在 `aux.db` 的 `push_subscriptions`，VAPID 密钥在 `runtime/vapid.json`，加密与签名用 `ring` 手写（`docs/komo_bot.md` §13.1「浏览器推送」）；service worker 与订阅界面在网页一侧。推送要求 https。
   iOS 要先"添加到主屏幕"才能收推送（16.4 起支持）。
4. **iPhone App（2026-12-27，`apps/ios/`；真机未实测）**：薄壳，界面仍是 Gateway 提供的网页，不重写、不打包。
   它补的是网页做不到的一件事：和 Gateway 直连，不绕公网（§5.2）。原先靠内置 Tailscale 联网，2026-12-31 去掉，只留账号登录（§5.1）。
   - **打开网页**：`WKWebView` 经本机的 HTTP CONNECT 代理访问 Komo 的公开地址，源、`Host`、`Origin` 都和浏览器一样，Gateway 不用为它开特例。
     代理要口令，而且只连那台 Komo：手机上别的 App 也连得到回环地址，不能让它们借道。
   - **先开网页，后连上网**（2026-12-31，安卓相同）：App 存着上次的首页（只有几 KB 的壳，网页的脚本在系统的网页缓存里，对话在网页自己的 IndexedDB 里）。
     重开时用它马上打开，经代理来的请求最多等 30 秒。每次打开、回到前台后另取一份首页存着。
     网页自己刷新照常去取新的。旧首页要的脚本已被新部署删掉时，网页自己重载一次（`apps/client/src/lib/build-version.ts`）。
   - **后台**：iOS 会收走后台 App 的套接字，回到前台时在原端口重开代理，网页不用重新加载。App 在后台时不联网，也没有系统通知。
   - **不用 Capacitor**：没有要打包的网页，也没有插件要用，它只会多一层。
   - 安装方法与免费账号的限制见 `apps/ios/README.md`。
5. **安卓 App（2026-12-28，`apps/android/`；2026-12-31 的改动未编译，真机未实测）**：和 iPhone App 同一个设计，联网部分是同一份 Go 代码（`apps/ios/tailnet/`）。
   - **网卡地址**：安卓不让 App 用 Go 标准库列网卡，改用系统的 `getifaddrs`。
   - **安装**：直接装 APK，没有过期时间，不上应用商店。App 在后台时不联网，也没有系统通知。
   - 安装与编译见 `apps/android/README.md`。

### 5.1 App 用账号登录（2026-12-31；iPhone 模拟器里用假的身份提供方走通，安卓未编译，真机未实测）

打开就是网页自己的登录页，用账号登录。

- **自己编的包可以预先写入地址**（`apps/address.xcconfig`，不进仓库），打开就是登录页，App 里也不能改。
  没有预先写入的包，第一次打开要填 Komo 的公开地址：只收 https，问过 `/healthz` 确认是 Komo 才记下；长按图标可以换。
- **换地址由服务器下发**：`/healthz` 带着 `public_url`，App 每次打开和回到前台时看一眼，变了就记下，下次打开换过去（新域名要重新登录一次）。
  新地址要答得出来、而且是同一个 `instance_id` 才换。换过去的地址后来不能用了，就回到预先写入的那个。
  所以换域名时，旧域名要留在 `extra_public_urls` 里，等每台手机都打开过一次。
- **登录在系统浏览器里做**：Google 不许在 App 的网页视图里登录。外壳拦下去 `/auth/login` 的跳转，加上 `app=<口令的 SHA-256>`，
  交给 iOS 的 `ASWebAuthenticationSession` / 安卓的 Custom Tab。登录完 Gateway 跳 `komo://signed-in?code=…`，外壳带着码和留在
  App 里的口令打开 `/auth/app`，换来网页视图自己的登录 cookie。码两分钟、用一次；别的 App 抢到这个跳转，没有口令也换不了。
- **设备清单**里显示成「Komo App · iPhone」这样：外壳在 User-Agent 末尾加 `KomoApp/1`。

### 5.2 手机直连：内置 EasyTier（2026-12-31；模拟器与本机端到端测试走通，真机与外网未实测）

公开地址要绕 Cloudflare。`[easytier] enabled = true` 时，App 登录后会自动和 Gateway 打洞直连，通了就不绕路，不通照常走公开地址。
手机上不用设置，也不用公共节点。

- **一直是同一个地址**：网页视图打开的始终是公开地址，底下的本机代理选路。所以登录、`Origin`、缓存都不受影响。
  直连用的也是这个域名的真证书，由 `komo-direct` 向 Let's Encrypt 申请（HTTP-01，经公开地址的 80 端口或隧道来核对，
  Gateway 把 `/.well-known/acme-challenge/*` 转给它），存在 `<data_dir>/runtime/easytier/certs`。证书办好之前手机拿不到配置。
- **接头**：手机带着登录 cookie 取 `GET /v1/direct`（网络名、密钥、地址），再开 `GET /v1/direct/relay`（SSE，往手机）配
  `POST /v1/direct/relay/{id}`（往回），两边合成 EasyTier 要的双向字节流。它只用来商量怎么打洞，对话不从这里走。
- **服务器上有两个 EasyTier 节点**：`komo` 是真正的那个，`komo-relay` 只管接头。EasyTier 不会对已经连着的节点打洞，手机直接连前者就永远走中转。
- **切换**：确认能经直连问到 `/healthz` 才切过去，然后断开闲着的公网连接，网页自己重连；直连断了就反过来。退到后台收起直连，回来再连。
- **安全**：直连进来的请求转给主监听，登录、`Host`、`Origin` 照常查，拿到网络密钥的人也只走得到登录页。密钥每次启动随机生成，不落盘。
- **代价**：App 多占约 200 MB 内存，服务器多一个约 320 MB 的进程（EasyTier 的 Go 库在 WebAssembly 里跑核心，编译结果常驻内存，没有释放的办法）。

## 6. 阶段

> 6.1、6.2 是当时的实施记录，里面的桌面壳、设备令牌、`komo web`、`update.rs` 都已删除。

| 阶段 | 内容 | 完成的标志 |
|---|---|---|
| C0（**已做**，§6.1） | workspace、协议类型生成、`packages/api`、Start SPA 壳与 token、多语言骨架（文案表、语言切换、lint）、Gateway 提供静态文件与 cookie 鉴权 | 打开 7777 上的新壳，能列会话、能收 SSE，能在中英文之间切换 |
| C1（**已做**，§6.2） | 按 §3 的顺序逐节迁移，对齐原型；每节的文案同时进中英文两份 | web.md 每一节都有新版对应，且两种语言下都检查过；`apps/web` 与 `serve.mjs` 删除 |
| C2（**已删除**，2026-12-30，§4） | Electron 壳 | — |
| C3 | 远程访问（Tailscale 或 Tunnel，`public_url` / `trusted_hosts`）、PWA 与 Web Push（§5 的 1–3） | iPhone 主屏幕上的 PWA 能聊天、收确认卡推送 |
| C4 | iPhone App、安卓 App（§5 的 4、5） | 装到真机，登录一次后能聊天 |

### 6.1 C0 实际做了什么（2026-11-02）

| 项 | 位置 | 状态 |
|---|---|---|
| pnpm workspace（D4） | 根 `package.json` / `pnpm-workspace.yaml`；`apps/client`、`packages/protocol`、`packages/api`；`apps/desktop` 不在 C0，原型 `apps/web` 不动 | 完成。`pnpm install` / `build` / `lint` / `typecheck` 都过 |
| 协议类型（D3） | kernel 的 `ts` feature（默认关）；`protocol/ts.rs` 导出到 `packages/protocol/src/generated/`；`cargo test -p komo-kernel --features ts` 核对生成物是最新的，`KOMO_UPDATE_TS=1` 重新生成；§13.4 已登记 `ts-rs` | 完成，**导出的是最小集合**：`ErrorBody`（`ApiError`、`ErrorCode`）、`HealthResponse`、`SessionListResponse`（`SessionSummary`、`RunState`、`WaitReason`…）、`EventQuery`、`EventPage`、`SseFrame`、登录的几个类型（2026-11-14 起；原配对的两个类型已删） |
| `packages/api` | `fetch` 封装（同源相对路径、cookie、失败统一成 `ApiError`）、`subscribeSession`（SSE 带游标续传）、按资源组织的 Query key、`useSessions` / `useHealth` / `useSessionStream`、`invalidateOnFrame` | 完成 |
| SPA 壳 | `apps/client`：TanStack Start SPA 模式 + Tailwind v4（DESIGN.md token 在 `src/styles.css` 的 `@theme`）+ shadcn/ui 初始化（`components.json`、`cn`、一个 Button）；左栏会话列表、选中后显示 SSE 帧、语言切换 | 完成，界面只到"列会话、看事件流"，其余留给 C1 |
| 多语言（D9） | Paraglide JS（`messages/{zh-CN,en}.json`）；偏好存 `localStorage`，没选过按系统语言（`zh*` 中文，其余英文）；日期、相对时间、数字走 `Intl`；`pnpm lint` 里 `scripts/lint-i18n.mjs` 在 JSX 里发现中文字面量就报错。读 json 的 inlang 插件是本地依赖（构建不联网），编译走 `scripts/compile-i18n.mjs`，少一条文案就失败 | 完成 |
| Gateway 静态文件（D5） | `[web] dir`（没配退到二进制旁的 `web/`）；`/v1/*`、`/healthz` 照旧，其余先找文件、无扩展名回落壳 html；目录不存在只是没有网页；`komo config check` 对不存在的目录给警告 | 完成；`[web] dir` 与 `trusted_hosts` 是**启动期键**（改了重载会报"需要 `komo gateway restart`"） |
| 鉴权（D6） | C0 时是配对码换 cookie；**2026-11-14 改成 OIDC 登录 + 设备令牌（§9）**：`komo web [--no-open]` 只打开地址，`/auth/*` 与 `/v1/auth/sessions`，`auth` 层认本机令牌、设备令牌或 cookie，cookie 的写请求核对 Origin；所有路由先过 Host 校验；Rust 单测与 `tests/web` 集成测试 | 服务端完成（真实提供方未实测），网页一侧待做 |
| 开发流程 | `apps/client/vite-gateway-proxy.ts`：`pnpm dev` 把 `/v1`、`/healthz` 转给本机 Gateway，令牌每次请求现读 `$KOMO_HOME/runtime/gateway.json` | 完成；开发模式下令牌由代理带，**不需要配对** |
| 发布约定（§13.6） | 包里多 `web/`；`release.yml` 构建并打进归档，`install.sh`、`update.rs` 装到二进制旁（`web` 是指向 `komo-web/<代次>/` 的符号链接，一次 `rename` 换上） | 完成，三处一起改；`update.rs` 有单测，`release.yml` / `install.sh` 没法本地跑，只对过路径 |

**与上文规格的偏离与取舍**

- **构建产物在 `apps/client/dist/client/`，不是 `dist/`**：Start 的 client 环境这么输出（旁边的 `dist/server` 用不到）。开发时 `[web] dir` 指 `apps/client/dist/client`，`release.yml` 拷的也是这个目录。壳 html 是 `_shell.html`，Gateway 回落时先找它，再找 `index.html`。
- **SSE 自己重连，不用 `EventSource` 的自动重连**：浏览器只记最后一个 `id:`，而 `run_status` / `assistant_delta` 这类派生帧与源事件同号，拿它当游标可能跳过还没送到的源事件。`subscribeSession` 记的是原始事件（`event` 帧）的 seq，`error` 来了就关掉自动重连，按退避自己重开并带 `?from=<seq>`。
- **`Event` 没有 derive 能描述的形状**（自定义序列化），线上给 `WireEvent` 这个裸信封（`type` + `data`），`data` 是 `unknown`，由界面按 `type` 收窄；`SseEvent::NestedCalls.calls` 同样是 `unknown[]`。线上 `skip_serializing_if` 的 `Vec`（如 `ApiError.keys`）为空时不出现，TS 里仍是必填，`ApiError` 读的时候补成空数组。
- **（C0 当时的做法，已被 §9 取代）配对码两分钟失效、会话 cookie 在内存里、Gateway 重启就全部失效。** 现在会话落盘、`Secure` 看 `public_url` 的协议，不再看 `X-Forwarded-Proto`。
- **Host 校验只比主机名，端口不参与**；监听地址 `0.0.0.0` 时 `0.0.0.0` 本身也放行（本机客户端用发现文件里的 `base_url` 连）。cookie 写请求缺 `Origin` 按不同源处理（浏览器发 POST 一定带）。
- **Paraglide 构建时从 jsDelivr 取 inlang 的 message-format 插件**（`project.inlang/settings.json` 的 `modules`），缓存在 `project.inlang/cache`（已忽略）；第一次构建需要联网。
- **TypeScript 7**（原生 `tsc`）；`pnpm lint` = 自写的 i18n 检查脚本（oxc-parser 解析 JSX）+ oxlint 默认规则（不带配置文件，按 `.gitignore` 跳过生成物）。ESLint 与 typescript-eslint 已移除——后者只支持 TypeScript <6.1。
- pnpm 11 的"发布满一定天数才装"策略把三个新版本拦下，已按提示加进 `pnpm-workspace.yaml` 的 `minimumReleaseAgeExclude`。

**留给 C1 的事**：按 §3 的顺序迁移界面（会话树与对话流先行）；`SessionSummary` 以外的协议类型按用到的补 `ts-rs` 派生并列进 `export_all`；`WireEvent.data` 的按 `type` 收窄类型；错误 `code` 的完整译文表；`public_url` / 二维码 / 设备令牌（C3）；移动端布局（C0 的侧栏在窄屏下直接隐藏，没有会话切换入口）；`/pair` 页面的样式与失败重试体验；`apps/web` 与 `serve.mjs` 的删除。

### 6.2 C1 实际做了什么（2026-11-03）

| 段 | 内容 | 状态 |
|---|---|---|
| 第一段 | 会话列表、对话流与轨迹、改动卡片与改动页（Gateway 端 web.md §16）、输入框、右栏、⌘K | 完成 |
| 第二段 | 待处理页、公共页面部件（`components/page.tsx`、`ui/*`） | 完成 |
| 第三段 | 设置弹窗（模型、配置、环境变量、记忆索引、MCP、Gateway、渠道）、记忆页、事项页、定时页；两处前段遗留（回答 Markdown 的嵌套与链接、上下文卡无窗口时的 `—`）；删除原型 | 完成 |

- **类型来源**：记忆、事项、定时与设置的线上类型都由 kernel 的 `ts` feature 生成到 `packages/protocol`（`protocol/ts.rs` 的 `export_all` 又列了几十个类型，连带 `MemoryItem`、`Matter`、`CronJob`、`ConfigModelsResponse` 等的嵌套类型；`CronJob` 里的 `ModelConfig`、记忆提取元数据里的 `EffortSetting` 这类界面不用的深层类型按 `unknown` 导出）。线上 `skip_serializing_if` 为空时不出现的 `Vec` 字段，在 TS 里按可选导出（`ts(as = "Option<Vec<T>>")`），用时要 `?? []`；没有 `skip_serializing_if` 的 `Option` 在线上是 `null`（`since`、`ModelWindow.window`），按 `T | null` 导出。`packages/api/src/types.ts` 里只剩没法生成的 pi 树投影（`SessionTree`、`TreeEntry`）。
- **偏离与取舍**：见 `web.md` §17。要点：不搬原型"改连的 Gateway"（换 Gateway 就是换地址，Electron 经 `window.komoDesktop.connection.openSettings()`）；页面路由用路径而不是 hash；设置入口 `/settings` 打开弹窗后换回 `/`。
- **原型删除**：`apps/web`（含 `serve.mjs`）删除；演示与截图工具挪到 `apps/client/scripts/`（`replay-model.mjs` 回放真实会话造演示对话，`shot.mjs` 按真实视口截图）。`AGENTS.md`、`web.md`、`DESIGN.md`、`PRODUCT.md`、`roadmap-muse.md` 里指向原型的说法已改；`komo_bot.md` 里的历史记录（2026-10-30 的实现流水）保持原文。
- **遗留**：定时页已删（定时并进目标，2026-11-14），新建 / 修改走对话或 `komo goal|area schedule`；目标页要的服务端接口（详情 `overview`、运行历史、绑定支线、对话列表的 `goal`）3a-2 已做，`packages/protocol` 的生成类型待重新生成、页面是 3b；右栏"连接"卡还没接渠道与 MCP 状态（设置弹窗「连接」要的服务端接口 4a 已做：`GET /v1/mcp` 带开关与 `endpoint`，`PUT /v1/mcp/{name}`、`PUT /v1/mcp/{name}/tools/{tool}`、`GET /v1/skills`、`PUT /v1/skills/{name}`，`[models] main`，页面是 4b）；`WireEvent.data` 按 `type` 收窄的类型与错误 `code` 的完整译文表仍是按需补；移动端的会话切换入口、`/pair` 页面的失败重试体验（C0 遗留）；C2 的 `komoDesktop.connection.openSettings` 只有类型声明（`apps/client/src/komo-desktop.d.ts`），壳还没做。

## 7. 参考：Hermes Agent 与 DeepSeek Harness

2026-11-01 读的 `NousResearch/hermes-agent` 仓库（`web/README.md`、`apps/desktop/README.md`）：

- **网页面板**（`web/`）：Vite + React 19 + TypeScript + Tailwind v4 + shadcn 风格组件。构建到 `hermes_cli/web_dist/`，
  打进 Python 包，由自家后端（FastAPI，`hermes dashboard`，本机 9119 端口）当静态 SPA 提供；开发时用 Vite 把 `/api`
  代理过去。没有部署到 Cloudflare 这类托管平台。
- **桌面版**（`apps/desktop`）：Electron。渲染进程和浏览器面板共用 `apps/shared` 这层传输代码。连接分三种：本机托管的
  后端、手动填写的远程 Gateway、Hermes Cloud。连远程时先探测鉴权方式（token 或 OAuth），HTTP 和 WebSocket 都测通了
  才保存，令牌用 `safeStorage` 加密；每个连接可以配额外请求头，给访问代理用，但 `Authorization`、`Cookie`、`Host`、
  `Origin` 这类请求头不让覆盖。切换连接时清掉绑定在旧 Gateway 上的状态，让查询缓存失效。macOS 用 electron-updater 更新。

komo 照搬的：网页由 Gateway 托管、跟后端一起发布（D5）；界面与传输层各端共用（D4 的 `packages/api`）。不照搬的：Hermes 用 WebSocket JSON-RPC，komo 沿用现有的
HTTP + SSE。

DeepSeek Harness（`deepseek-ai/deepseek-harness`，同日读的公开部署文档与 `apps/desktop/README.md`）：

- **网页**：`dsh web` 在 `127.0.0.1:3080` 上同时提供界面和 API，实时消息走 WebSocket。启动时打印带启动令牌的网址，
  访问 `/` 时把令牌换成签名的会话 cookie。Host 校验只接受回环地址、监听地址和 `--trusted-host` 列出的域名，其余 API
  请求 403。公开访问交给反向代理或隧道，`--public-url` 告诉它浏览器用的地址，也可以用 `--tls-cert` / `--tls-key`
  直接开 HTTPS。
- **桌面版**：Electron + electron-builder。Electron 起子进程跑后端，监听 `127.0.0.1` 上系统分配的端口；界面用自定义协议
  `dsh-app://app/` 加载打包好的网页，请求由主进程转发给后端，凭据只附加在自己的窗口上，渲染进程拿不到令牌。Electron
  壳与 dsh 永远同一个版本号，后端升级就是一次桌面发布。

komo 照搬的：Host 校验（D6）、`public_url` / `trusted_hosts`（§5）。

## 8. 待定

- D2–D4、D6、D8 待认可；D9 里用 Paraglide JS 做文案表也待认可（备选 i18next，运行时加载、生态更大，但键名没有类型检查）。
- 第三种语言要不要做、谁来维护译文（C1 前）。
- D3 的新依赖（`ts-rs`）要先补 §13.4 的依赖表；不加的话，退路是用 `schemars` 出 JSON Schema 再转 TypeScript，依赖一样要登记。
- 包管理器用 pnpm。
- ~~设备清单与令牌放在哪（C3 前）~~：已定，`aux.db` 的 `auth_sessions`（§9）。
- ~~远程访问先用 Tailscale 还是 Cloudflare Tunnel + Access（C3 前）~~：两个都用（2026-12-11）。Tunnel 域名是主地址；Tailscale 用 `tailscale serve` 挂 HTTPS 转到 Gateway，不加监听配置，登录靠 `extra_public_urls`（§9）。设置里内置的 Tailscale 开关 2026-12-31 删除。

## 9. 登录：OIDC、操作者怎么实测（2026-11-14）

> 2026-12-31：可以再配一个 Google 登录（§9.2），和 `[auth.oidc]` 的提供方并存，登录页上各一个按钮。

> 状态：**服务端已实现，未对真实的身份提供方实测**；网页（跳登录、「关于」里的账号与退出）由各自的步骤做。设计在 `redesign.md` §2.9（P19–P21），接口与配置键的权威描述在 `komo_bot.md` §13.1「登录」。

**一图看流程**

```text
网页      浏览器 ──GET /auth/login──▶ Gateway ──303──▶ 提供方（登录）
                                                        │ 303 带 code + state
          浏览器 ◀──303 + Set-Cookie komo_session── Gateway ◀── GET /auth/callback

```

**凭据与权限**：所有 `/v1/**` 接受本机令牌或登录 cookie；`/healthz`、`/auth/*` 不要求登录。本机令牌（`runtime/gateway.json`）给 `komo gateway start` 与本机开发，不经 OIDC——身份提供方挂了，登到机器上处理。没配 `[auth.oidc]` 时网页只能在跑 Gateway 的机器上用 `komo gateway start` 打印的链接进：它用本机令牌换一条一次性登录链接（`POST /v1/auth/local-link` → `/auth/local?code=…`，两分钟、用一次）打开，浏览器拿到的是普通的网页会话（账号记为 `local`，2026-11-17）；直接打开地址会看到说明页（`GET /auth/me` 报 `oidc_configured: false`，`komo config check` 有警告）。

### 9.1 操作者怎么实测（**未实测**：本机没有真实的 Pocket ID，下面是照标准写的步骤，第一次跑要边做边核对）

**1. 在 Pocket ID 里建 OIDC 客户端**（管理界面 → OIDC Clients → Add）

- 回调地址（Callback URLs）：`<public_url>/auth/callback`，例如 `https://komo.example.com/auth/callback`。**只填这一个**。
- 登出回调可不填。要用 client secret 就保持默认的机密客户端（记下 Client ID 与 Client Secret）；不想放 secret 就勾「公开客户端」并开启 PKCE（komo 两种都支持，没有 secret 时只靠 PKCE）。
- 记下 Pocket ID 的地址作为 `issuer`（它的发现文档在 `<issuer>/.well-known/openid-configuration`，先 `curl` 一下确认 `issuer` 字段与你填的一致、`jwks_uri` 能打开）。
- 在 Pocket ID 里查到你自己的 `sub`（用户的 ID），或确认你的邮箱已验证——二选一写进名单。

**2. 配 komo**（在跑 Gateway 的那台机器上）

`config.toml`：

```toml
[auth.oidc]
issuer = "https://id.example.com"
client_id = "<Pocket ID 给的 Client ID>"
public_url = "https://komo.example.com"
# extra_public_urls = ["https://komo.<tailnet>.ts.net:8443"]   # 可选：另外能登录的入口
allowed_subjects = ["<你的 sub>"]      # 或 allowed_emails = ["me@example.com"]
```

**多个入口**（2026-12-11）：同一台 Gateway 可以同时经隧道域名与 tailnet 地址访问。`public_url` 是主地址，
Telegram 链接、推送 subject、MCP 授权回调只用它；`extra_public_urls` 列出其余入口。登录按请求的
`Host`（只比主机名）选回调地址，选中的地址记在这次登录的临时状态里，换令牌时原样再给；认不出的 `Host`
（经隧道被改写成内网地址）用主地址。每个入口的 `<地址>/auth/callback` 都要在提供方登记；这些地址的主机都自动
放进 Host 校验，它们的源也都算 `Origin` 同源。会话 cookie 不跨入口：每个入口各登录一次。

`.env`（权限 600）：`KOMO_OIDC_CLIENT_SECRET=<Client Secret>`（公开客户端不用写）。变量名可用 `client_secret_env` 改。`[auth.oidc]` 是启动期键：改完 `komo gateway restart`。设置页里不应再有 `auth.oidc` 的「未配置登录」警告，也不应有 error。公开地址的域名要能打到 Gateway（Cloudflare 隧道 / Tailscale 已有，`public_url` 的主机会自动放进 Host 校验）。

**3. 验网页登录**

1. 浏览器打开 `<public_url>/auth/login`：应跳到 Pocket ID 登录，登完回到 `/`；开发者工具里应有 `komo_session`（HttpOnly、SameSite=Lax、https 下 Secure）。
2. `curl -b 'komo_session=…'`（或浏览器里）`GET <public_url>/auth/me`：`authenticated: true`、`credential: "web"`、`subject` 是你的 sub。`GET /v1/sessions` 能通。
3. **名单外的账号**：用另一个 Pocket ID 账号登录应得到「不允许登录」页（403），Gateway 日志有一条 warn。
4. **重启不掉登录**：`komo gateway restart` 后同一个 cookie 仍然有效。
5. **退出**：`POST /auth/logout`（浏览器里带同源 Origin）后 cookie 作废，`/auth/me` 回 `authenticated: false`。
6. **跨站写被挡**：带 cookie 但 `Origin` 不是 `public_url` 的 `POST /v1/sessions` 应 403。
7. **没有 SSE 断流**：登录后打开一个会话，事件流（`/v1/sessions/{id}/events`）经 Cloudflare 隧道应照常（`docs/redesign.md` §2.9 里「事件流经过这层是否正常」仍待核实）。

### 9.2 加上 Google 登录（2026-12-31；用假的提供方测过，未对真的 Google 实测）

1. Google Cloud Console → Google Auth Platform → Clients → 新建，类型选 **Web application**。「Authorized redirect URIs」给每个入口各填一条
   `<地址>/auth/callback`（`public_url` 和 `extra_public_urls` 里的都要）。
2. `config.toml`（要先有 `[auth.oidc]`，公开地址用它的；都是启动期键）：

   ```toml
   [auth.google]
   client_id = "<…>.apps.googleusercontent.com"
   # allowed_emails = ["me@gmail.com"]                  # 省略时用 [auth.oidc] 的 allowed_emails
   # client_secret_env = "KOMO_GOOGLE_CLIENT_SECRET"    # 默认
   ```

3. `.env` 里放 `KOMO_GOOGLE_CLIENT_SECRET=<Client secret>`，重启 Gateway。`[auth.oidc] name` 可以改另一个按钮上的名字，比如 `"Pocket ID"`。

**已知没有的东西**：登录失败次数限制（交给身份提供方）、`next` 之外的登录后落点、多用户、登录的绝对寿命上限（网页会话只要 7 天内用过就一直续）。

# 写代码的任务的沙箱

> 状态：现行规格（2026-12-28）。实现在 `komo-tools/src/jail/`、`komo-app/src/worker/workspace.rs`。

## 1. 管什么

`task.start` 带 `cwd: "<仓库>"`（给不给 `worktree` 都一样）派出去的 worker，每个在自己的 bwrap 沙箱里干活：

- 只写得了自己的代码副本、自己的家目录和 `/tmp`；
- 看不到 Komo 的密钥和数据、用户的家目录、别的任务；
- 只连得上名单里的网站；
- 内存、CPU、进程数有上限。

不管：bot 自己的对话、不带 `--cwd` 的 worker。它们照旧按 bot 的 `sandbox` 档位跑（`docs/lean.md` §2.3）。

**起不来就报错，不会改成不隔离地跑。** 派任务前先试跑一次（`Jails::check`），之后每条命令也只有"在沙箱里跑"和"报错"两条路。
是不是沙箱任务只看工作目录在不在 `{data_dir}/worktrees/` 里，那是派出时定下的，模型改不了。

## 2. 沙箱里有什么

| 位置 | 内容 |
|---|---|
| `/usr`、`/bin`、`/lib*` | 系统的，只读 |
| `/etc` | 只有跑程序要的几样：用户名单、证书、时区、动态库配置 |
| `~/.rustup`、`~/.cargo/bin`、`~/.local/node` | 工具链，只读。装不了新的工具链版本 |
| 代码副本 | 可写（bot 是 `read-only` 档位时只读） |
| 家目录 | `{data_dir}/sandboxes/<名>/home`，可写，跨命令保留（依赖缓存在这里） |
| `/tmp` | `{data_dir}/sandboxes/<名>/tmp`，可写，跨命令保留 |
| 这个会话的 `tool-output/`、`artifacts/`，skill 目录 | 只读 |

没有别的。新的用户、进程、网络、IPC 空间，没有任何特权，不许再套一层。环境变量不从 Gateway 带进来。

`read` / `edit` 在 Gateway 进程里执行，bwrap 管不到，由 `jail::Confined` 按真实路径拦在同一个范围里。核对之后、打开之前
路径被换成符号链接的，`paths::open_real` 用打开的描述符再核对一次。项目规范文件（`AGENTS.md`）从副本里读时同样核对。

## 3. 代码副本与交回

不用 `git worktree`：它要写原仓库的 `.git`。改成 `git clone --shared`：对象借原仓库的（只读挂进来），不重复占盘。远程地址里
的登录信息不带进去，提交用的名字和邮箱照原仓库。原仓库里先建好分支 `komo/<名>` 占住起点，借的对象不会被清理掉。

任务能改自己副本的 `.git/config`，里面的过滤器、`fsmonitor` 会在跑 git 的那一方执行。所以**宿主对副本跑的每条 git 都在同一个沙箱里跑**
（看改动、拍快照、打包）。bot 看改动也在原仓库的分支上看，不要进副本目录跑 git。

交回：每轮结束和每次用 `task.list` 看它的详情时，在沙箱里把分支打成一个 bundle，再由原仓库 `git fetch` 这个包到同名分支。
没提交的改动不交回，`status` 会提醒。任务默认没有任何登录信息（派出时用 `--secret` 点名的保险库密钥除外，`docs/vault.md` §3），推送和开 PR 由派它的 bot 做。

删除会话时不自动清理，网页和命令行会列出要删的目录和分支。

## 4. 联网

沙箱没有网卡。`komo __task-net` 在里面开一个本机端口，转到挂进来的 unix socket，另一头是 Gateway 里的代理：只接受
`CONNECT 主机:443`，主机要在名单里，否则回 403 并写明改哪个配置。`HTTPS_PROXY` 等变量已经设好，git、cargo、npm、pip、go 都认。
连不到 Gateway 自己和内网。

内置名单是代码托管和各语言装依赖的地方，见 `jail/net.rs` 的 `DEFAULT_HOSTS`。加别的：

```toml
[execution]
task_hosts = ["git.example.com", "*.example.org"]
```

放行一个网站也就允许把代码发到那里，加之前想清楚。

## 5. 用不了的

- `komo` 命令：它能操作整个 Gateway。要用户决定的事写「状态：受阻」交回，由派它的 bot 去问。
- MCP 工具和别的 agent（`docs/acp.md`）：在 Gateway 这边执行，带着用户的登录，从能力面里去掉。
- `sudo`。

## 6. 配置

```toml
[execution]
task_sandbox = true      # false = 明确不要沙箱（macOS 没有 bwrap，要派写代码的任务只能关掉）
task_hosts = []          # 除内置名单外还能连的
task_memory_mib = 4096   # 一条命令最多用多少内存，0 = 不限
task_cpus = 4            # 几个 CPU 核，0 = 不限
```

热生效。限额按**一条命令**（连同它起的进程）算，不是整个任务；两项都是 0 时不经过 systemd，进程数也不限。

## 7. 机器要准备什么

- bwrap：先认装在 `komo` 旁边的 `komo-bwrap`，再认系统的。只想给任务用、不改 bot 自己的 shell，就放成 `komo-bwrap`：
  系统里有 `bwrap` 时，bot 的 shell 也会用它把数据目录挂成只读，命令里的 `sudo` 随之失效。
- 限额要用户级 systemd：`sudo loginctl enable-linger <跑 Gateway 的用户>`。没有它就把两个限额都设成 0。
- 内核允许普通用户建 user namespace。容器里要允许嵌套（incus 是 `security.nesting`）。

## 8. 验证

- 有测试：看不到密钥和别的任务、连不到本机端口、`read` / `edit` 出不去、起不来时命令没跑、名单、端到端派一个任务改代码并取回分支。
  没有 bwrap 的机器上，真起沙箱的那几条会跳过并打印原因。
- 没验证：限额与 bwrap 一起跑（要用户级 systemd）、用真模型跑一次完整任务。

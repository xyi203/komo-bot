# komo

Rust 写的个人 Agent 框架：一个常驻的 Gateway 服务，用网页对话和设置，手机 App 装的也是这个网页。
命令行只管服务的起停。

设计文档是唯一真相：[`docs/komo_bot.md`](docs/komo_bot.md)。

## 安装

从 GitHub release 装（macOS 与 Linux，arm64 与 amd64）：

```bash
curl -fsSL https://raw.githubusercontent.com/xyi203/komo-bot/main/scripts/install.sh | bash
```

默认装到 `~/.local/bin/komo`（不用 sudo；`--prefix` 可改）。安装脚本在
[`scripts/install.sh`](scripts/install.sh)；2026-10-15 之前的地址 `…/main/install.sh` 已经失效。

或者自己编（不需要 openssl-devel，见 [`docs/komo_bot.md`](docs/komo_bot.md) §13.4）：

```bash
cargo build --release
cargo test --workspace
cargo run -- gateway --foreground
```

改完本地代码要换上正在用的 komo：`scripts/install-local.sh`（编译 release、原子替换
`~/.local/bin/komo`、重启 Gateway；`--no-restart` 只装不重启）。Gateway 是系统级 systemd 服务时用
`scripts/install-and-restart.sh`：先拿安装锁（另一次安装没做完就报错，`--queue` 排队），备份到 `~/komo-backup-<时间>-<标签>/`，
装完把重启与核对交给临时单元跑完（网页不到 200 就自动回滚），结论写进备份目录的 `result`，`--wait` 等它、打印回滚命令。

装好之后启动服务：

```bash
komo gateway start
```

第一次会在数据目录（`KOMO_HOME`，默认 `~/.komo`）生成一份配置，然后打印一条一次性网页链接，打开就已登录。
在网页里选一家模型服务、填 API key，就能开始聊，不用手改文件。链接两分钟内有效、只能用一次，要新的就再运行一遍。

其余命令：`komo gateway stop`、`restart`、`status`，以及给服务管理器和容器用的 `komo gateway --foreground`。

升级是重跑一遍安装脚本，再 `komo gateway restart`（详见 [`docs/komo_bot.md`](docs/komo_bot.md) §13.6）。

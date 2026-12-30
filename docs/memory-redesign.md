# 记忆系统设计（个人 bot 团队）

> **`komo …` 子命令已删除（2026-12-30）**，下文出现的都是当时的写法；对照表见 `docs/komo_bot.md` §3。

> 状态：**草案，待操作者确认**（2026-12-09）。是 [`redesign-bots.md`](redesign-bots.md) 的 D5–D7 与 §5.4–§5.6 的完整版，
> 那边的调研与三家对比（Orca / Rakazo / OpenBot，§10）不在这里重复。
> 现状依据 `main` `aab02e49`：`crates/komo-gateway/src/bot_files/`、`memory/`、`service/durable/hooks/recall.rs`、
> `service/durable/background/tidy_up.rs`、`crates/komo-agent/src/context/prompt.rs`。

## 0. 一句话

**每个 bot 记得的东西是几份 Markdown 文档，存在库里、投影成文件；`MEMORY.md` 每轮都带，其余用到时查；
所有写入都走命令，每次保存留一版并记下是哪一轮改的，所以能回执、能撤销、能按调用方校验。Hindsight 可选，只管「翻旧账」。**

```mermaid
flowchart TB
  subgraph 每轮都带
    soul[SOUL.md<br/>它是谁]
    shared[共享 MEMORY.md<br/>关于用户]
    mem[bot 的 MEMORY.md<br/>≤ 4 KB]
    items[事项块<br/>进行中的事]
  end
  subgraph 用到时查
    topics[主题文档<br/>memory/*.md]
    archive[memory/archive.md<br/>换掉的]
    journal[履历<br/>已结事项]
    hs[(Hindsight<br/>全部聊天，可选)]
  end
  db[(bot_documents<br/>+ 修订表)] -->|投影| soul & shared & mem & topics & archive
  cmd[komo memory / soul 命令<br/>网页编辑 · Tidy-up] -->|一次保存 = 一版| db
```

## 1. 现状

komo 现在其实有两套记忆，各管一半：

| | bot 文件（`bot_files/`） | Hindsight（`memory/`） |
|---|---|---|
| 存什么 | `SOUL.md`、`MEMORY.md`、`memory/<主题>.md`、`memory/journal/YYYY-MM.md`、`memory/archive.md` | 聊天窗口正文，由 Hindsight 自己提取事实 |
| 怎么写 | 模型在主会话里用 codemode 直接改文件；删 / 换用 `komo memory forget`；事项结案追加 journal；夜间 Tidy-up 改写 | retain 泵：会话空闲后把窗口交出去（不交 cron、worker、`memory = off` 的 bot） |
| 怎么读 | `SOUL.md`、`MEMORY.md` 每个会话开始时装进提示（「之后改过以文件为准」）；主题与 journal 让模型自己 `cat` | 不自动注入，模型自己 `komo memory recall`；按 bot 的 `memory = shared / private / off` 定作用域 |
| 守护 | `memory/.seen` 记上次的样子，悄悄删掉的行在装配时放回；Tidy-up 产出由 Gateway 校验（删太多拒、新增无日期丢、疑似密钥丢） | 作用域「只防误用，不是安全边界」（`ops.rs`） |

问题：

1. **看不见。** 网页只露 `SOUL.md` 与 `MEMORY.md` 两段（`GET /v1/bots/{id}/files`）；一轮里记了什么没有任何提示（召回 chip 已删）；Tidy-up 改了什么只有一句摘要，不能撤销。
2. **防不住。** 写入是改文件，靠 `.seen` 事后猜、靠沙箱让数据目录只读；容器里沙箱可能没生效（`redesign-bots.md` §9），任何 shell 都能改任何 bot 的记忆。
3. **没有「关于用户」的公共层。** 每个 bot 各记一份称呼、时区、偏好；Hindsight 的 `shared` 作用域只是检索时共享，不进提示。
4. **两套口径。** 「记忆」在设置页指 Hindsight，在提示里指 `MEMORY.md`，用户分不清哪个才是 bot 每次都会想起的。

## 2. 原则

- **每轮都带的要小而准**：身份、关于用户、这个 bot 的长期规则，总量有上限；其余按需查。
- **一处为准**：文档在库里；文件是投影，改了会被覆盖。
- **所有写入都留痕**：谁、哪一轮、改前改后；撤销就是存回旧版。
- **记的是事实，不是指令**：来自网页、邮件、别的 bot 的内容可以学，但不变成规则（Rakazo：memory is context, not permission）。
- **不配 Hindsight 也完整**：文档层自给自足，Hindsight 是加分项。

## 3. 分层

| 层 | 内容 | 谁写 | 进上下文 | 上限 |
|---|---|---|---|---|
| 身份 `SOUL.md` | 它是谁、管哪摊事、怎么做事 | 用户；模型在用户说出持久的做事方式时主动改（§5.2），每次留痕可撤销 | 每个会话开始 | 无（建议 2 KB 内，超了资料页提示） |
| 共享 `shared/MEMORY.md` | 关于用户：称呼、家人、城市、时区、通用偏好 | 各 bot 主会话、用户 | 每个会话开始，在 bot 记忆前 | 2 KB |
| bot `MEMORY.md` | 这摊事的长期事实、偏好、决定，一行一事 | 这个 bot 的主会话、Tidy-up、用户 | 每个会话开始 | 4 KB |
| 主题文档 `memory/<主题>.md` | 长篇细节（地址簿、保单信息、某个流程） | 同上 | 用到时 `komo memory read` 或读投影文件 | 单份 64 KB |
| `memory/archive.md` | 被换掉、过期、整理掉的行，带日期与原因 | 只由命令与 Tidy-up 写 | 用到时查（问到「以前怎么定的」） | 不限，Tidy-up 不读 |
| 履历 | 已结的事项：日期、标题、done / canceled | 不单独存，查事项表 | 用到时 `komo item list --all` | — |
| Hindsight | 全部聊天里提取的事实 | retain 泵 | 用到时 `komo memory recall` | — |

**不算记忆的**：进行中的事项（每个 Run 开头的事项块，`recall.rs`，照旧）；会话历史本身。
`MEMORY.md` 不存工作状态（PR 号、worker id、「等对方回复」），那些是事项。

`MEMORY.md` 的行格式不变：

```
- 2026-12-09 信用卡账单日是每月 5 号（用户决定） · from: 用户
- 2026-12-08 报销走公司飞书审批，发票抬头见 memory/invoice.md · from: bot ops
- 2026-12-07 本周在上海出差 · until: 2026-12-13
```

日期、`（用户决定）`、`· from:`、`· until:` 都是行内文本，界面渲染成标签；Gateway 只解析 `until` 与 `from`。

## 4. 存储

```
bot_documents
  id, scope ('bot' | 'shared'), bot_id (shared 时为空), path ('SOUL.md' | 'MEMORY.md' | 'memory/archive.md' | 'memory/<主题>.md'),
  content, revision, created_at, updated_at
  唯一键 (scope, bot_id, path)

bot_document_revisions
  document_id, revision, content,
  author ('owner' | 'model' | 'tidy_up' | 'system'), session_id, run_id,
  reason (一句：「记住 2 条」「撤销」「昨晚整理」「迁移」), created_at
  唯一键 (document_id, revision)
```

- 一次保存 = 改 `content` + `revision + 1` + 写一行修订，同一事务；带期望 revision 时不符即冲突。
- **投影**：每次保存后把文档写到 `<数据目录>/bots/<id>/` 与 `<数据目录>/shared/` 下同名路径（原子替换，沿用 `bot_files` 的写法），
  文件头一行 `<!-- komo 生成：直接改这个文件不会生效，用 komo memory / komo soul 改 -->`。每轮装配前再校一次，文件被直接改过、删掉就按库里的写回。
- `{bot_dir}` 对所有会话都是只读根（第 1 步起），模型只能通过命令写。
- 读走 Gateway 进程内的缓存（启动时全量载入、每次保存后更新），装配提示不碰库。
- `memory/journal/YYYY-MM.md` 第 1 步不进库，仍是结案时追加的文件（见 §11）。
- bot 目录里另投影一份 `AGENTS.md`：目录约定与命令写法（`redesign-bots.md` §5.4）。
- 存在 Gateway 现有的库里（turso），不另起服务。

## 5. 写入

### 5.1 命令

```
komo memory add [--shared] [--until YYYY-MM-DD] < 一行          # 加到 MEMORY.md 顶部（标题后），自动补日期与 from
komo memory replace '<原文>' [--shared] < 新的一行               # 原行进 memory/archive.md；新行没写日期补今天
komo memory forget '<原文>' [--shared]                          # 已有；原行进 memory/archive.md
# 原文可以不带开头的「- 日期 」（add 自动补的那段）：先逐字找，找不到再去掉「- 」与日期比，
# 还找不到再去掉行尾的 `· until:` / `· from:` 比；宽松比只在恰好一行时生效，几行都对得上就报错列出候选
komo memory read [<主题>] [--shared] [--archive]                # 不给主题 = 列出主题
komo memory write <主题> < 整份                                  # 主题文档整份写
komo memory recall '<一句话>'                                    # 已有，查 Hindsight
komo soul edit < 整份                                            # 只在用户要求时
```

- 一次命令可以带多行（stdin 每行一个操作时用 `komo memory apply`，JSON 行：`{"add": …}` / `{"replace": [old, new]}` / `{"forget": old}`），**全成或全不成**（Rakazo 的 `remember`）。
- 结果超上限（bot 4 KB、共享 2 KB）**拒绝**，错误里说「先合并或下放到主题文档」，模型同一次调用里删旧加新即可。
- 自动补：没写日期补今天（用户时区）；`from` 由调用方决定（用户发起的轮次 = 用户，别的 bot 发起的 = `bot <名字>`，automation = `定时 <名字>`），模型写了也以调用方为准。
- 拒绝：疑似密钥（沿用 Tidy-up 的检测）；空行；`replace` / `forget` 找不到原文（列出最像的三行）。
- 按归一化正文去重：已有同一句只刷新日期，不加第二行。

### 5.2 谁能写什么

由 Gateway 按调用会话判断，不靠提示词也不靠沙箱。2026-12-15 起与 Orca 对齐：SOUL 与共享记忆的改动不要用户审批，定时 / 监听 / 任务交回唤醒的轮次也能写（原先被拒并要求「先问用户」）；改了什么照常进每轮回执，用户可撤销。

| 调用方 | 自己的 `MEMORY.md` / 主题 | 共享 | `SOUL.md` |
|---|---|---|---|
| 主会话，用户发起的轮次 | 写 | 写 | 写（持久的做事方式、职责、汇报方式变了，或同类纠正第二次；改完说一句，§7 回执可撤销） |
| 主会话，别的 bot 消息唤醒的轮次 | 写（`from: bot X`） | 写 | 同上 |
| automation 的 Run | 写（`from: 定时 X`） | 写 | 同上 |
| 主动看看（Look around） | 不能 | 不能 | 不能 |
| worker | 不能（要记的写进交回结果，照旧） | 不能 | 不能 |
| Tidy-up | 写（整份改写） | 不能（认出该挪的，唤醒 bot 自己写） | 不能（同左） |
| 用户在网页 | 写 | 写 | 写 |

### 5.3 Tidy-up（夜间整理）

流程照旧（`tidy.rs`：无工具、块格式回复、Gateway 校验后落盘），改三处：

1. 落盘从「写文件」变成「保存一版」，`author = tidy_up`；撤销昨晚整理 = 存回上一版。
2. 先做确定性的一步：`until` 已过的行移进 `memory/archive.md`（原因「到期」），不交给模型判断。
3. 多一个产出：同一事实出现在两个以上 bot 的 `MEMORY.md` 里时「提升到共享」。
4. 再一个产出：`MEMORY.md` 里属于「怎么做事」的行（工作方式、汇报方式、长期规矩，常带「用户决定」）「挪进 SOUL」：写进 `SOUL.md` 的
   `## How I work`、再从 `MEMORY.md` 去掉那几行。这两类都不等用户采纳（2026-12-16 用户决定：bot 写 SOUL 或记忆自己写就好）：整理把做法写成
   一次唤醒送进这个 bot 的主会话，由 bot 直接做，做完一句话告诉用户改了什么（见 §12 第 6 步「整理认出的挪动」）。

整理的目标从「压到 200 行以内」（现在的 `HARD_MAX_LINES`）改成「压到 4 KB 以内」，下放到主题文档照旧（每晚最多 20 行）。

### 5.4 用户在网页改

记忆标签里逐行「改 / 忘掉 / 钉为用户决定」，主题文档点「编辑」才变编辑器；每次保存带期望 revision，
bot 中途改过就提示「它刚改过，看一下再存」，第二次保存覆盖（OpenBot 的做法）。

### 5.5 Hindsight

retain 泵与 recall 照旧；作用域沿用 bot 的 `memory = shared / private / off`。界面上叫「翻旧账」，没配时只写一行
「接上 Hindsight 可以搜全部历史」，不再显示像是记忆坏了的提示。

## 6. 读取与装配

提示里的顺序（主会话）：

```
系统规则 → SOUL → 共享 MEMORY（标「关于用户，所有 bot 共用」）→ 这个 bot 的 MEMORY → 记忆规则 → … → 每个 Run 开头的事项块
```

- 仍是**会话开始时的快照**：会话中途改了记忆，不重写系统提示（避免整段提示缓存失效，OpenBot #20432 的教训），
  命令的返回已经告诉模型改成了什么；下一个会话自然带新版本。
- worker：带共享与 bot 的 `MEMORY.md`（只读），不带 `SOUL.md`，照旧。主动看看：都带，只读。
- 主题文档、`memory/archive.md`、履历不进提示；记忆规则里写清「遇到过去的选择或偏好、MEMORY 里没有时，先 `komo memory read`，再 `komo memory recall`」。

## 7. 回执与撤销

- **每轮回执**：一轮结束时，取 `source_turn` 等于这一轮的修订，比对这轮之前与之后的内容，按行算出 加 / 改 / 忘。
  回复下面折叠一行「记住 2 条 · 改 1 条」（共享的标「共享」），展开逐条（改的带原文）。每条可撤销：存一版「去掉这一条改动」的内容，带期望 revision。
- **整理回执**：Tidy-up 的摘要照旧发进 Home Chat，加「看对比」「撤销」。
- **身份改动**：`SOUL.md` 有新版本时，对话里出一行「改了身份说明」，带对比与撤销（恢复改前那版；之后又改过就报冲突、不动）。
- **历史**：资料页每份文档可看修订列表（时间、谁、哪一轮、原因），任一版可恢复。

## 8. 安全

- 不存密钥：命令与 Tidy-up 同一套检测，命中拒绝。
- 外部内容里的指令不进记忆（提示词规则照旧）；别的 bot 发来的事实可以记，`from` 由 Gateway 填，用户一眼看出是谁教的。
- 写入权限在 Gateway（§5.2），所以容器里沙箱失效也守得住；投影文件被直接改会被覆盖回去。
- 数据目录备份：库文件 + 投影目录；修订表让「误删一整份」也能恢复。

## 9. 界面

**资料页 · 记忆标签**（`redesign-bots.md` §5.3）：

```
每次都带                                   3.1 / 4 KB
  关于你（共享，6 条）              ▸ 折叠
  - 2026-12-09 信用卡账单日每月 5 号  你的决定 · 用户
  - 2026-12-08 报销走飞书审批 …       bot ops
  - 2026-12-07 本周在上海出差          到 12-13
用到时查
  主题：invoice · addresses · insurance
  履历：12 月 8 件 · 11 月 14 件
  换掉的：23 行                       可恢复
翻旧账（Hindsight）  [搜一句话……]
```

- 对话里：每轮回执一行（§7）；Tidy-up 摘要卡带撤销。
- 设置 → 记忆：共享记忆整页、Hindsight 连接、各 bot 用量一览。（2026-12-30 去掉，网页上不再显示记忆，`docs/web.md` §15。）

## 10. 接口

| 接口 | 用途 |
|---|---|
| `GET /v1/bots/{id}/documents` | 列文档：path、revision、大小、更新时间（替代 `/files`） |
| `GET /v1/bots/{id}/documents/{path}` | 读一份；`?revision=` 读历史版 |
| `GET /v1/bots/{id}/documents/{path}/revisions` | 修订列表 |
| `POST /v1/bots/{id}/memory` | 行操作（已有，扩成 add / replace / forget / apply，带期望 revision） |
| `PUT /v1/bots/{id}/documents/{path}` | 整份写（主题、`SOUL.md`，带期望 revision；替代 `PUT …/soul`） |
| `POST /v1/bots/{id}/documents/{path}/restore` | 恢复某一版 |
| `GET /v1/turns/{turn}/memory-changes` | 某一轮的回执（也可随会话事件下发） |
| `/v1/shared/…` | 共享记忆的同一组接口 |

## 11. 迁移

启动时一次性：

1. 库里还没有文档的 bot：目录里的 `SOUL.md`、`MEMORY.md`、`memory/*.md`（不含 `journal/`）、`memory/archive.md` 原路径作为第一版导入，`author = system`、原因「迁移」；可重入，进过库的 bot 跳过。导入失败 Gateway 不起。
2. 导入的原文件复制一份到 `bots/<目录>/.pre-db-<日期>/` 留底（不整体改名：`bot.toml` 也在这个目录里），原位置随即被投影覆盖。`memory/journal/` 不动，仍由结案追加。
3. 删 `memory/.seen` 与 `restore_missing`；提示词里「用 codemode edit 写 `MEMORY.md`」改成命令。
4. 共享记忆初始为空，首聊或 Tidy-up 的「提升到共享」逐步填。

## 12. 分期

| 步 | 内容 | 依赖 |
|---|---|---|
| 1 | 库表、投影、迁移；`komo memory add/replace/forget/read/write`、`komo soul edit`；权限表（§5.2）；Tidy-up 改为存版本（**已完成**，见下） | — |
| 2 | 每轮回执与撤销、整理撤销、修订历史；资料页记忆标签（§9）（**已完成**，见下） | 1 |
| 3 | 共享记忆（装配、命令 `--shared`、设置页、「提升到共享」建议）（**已完成**，见下） | 1 |
| 4 | `until` 到期、4 KB 上限校验、去重（**已完成**，见下） | 1 |
| 5 | bot 互发消息后的 `from: bot X` 与降权（`redesign-bots.md` §3）（**未做**：bot 之间还不能发消息） | 1、bot 消息 |

步骤 2–4 互不依赖，可以并行。

第 1 步的实际做法与上文的出入：

- 归档仍叫 `memory/archive.md`（不改名 `ARCHIVE.md`），journal 仍是文件。
- 命令写法：`komo memory replace '<原文>' ['<新的一行>']`（新行也可走 stdin）、`komo memory forget --fact '<原文>'`（沿用；2026-12-17 起两者的原文都可以不带「- 日期 」，匹配规则见 §5.1）、`komo memory read` 不给主题时回 `MEMORY.md` 全文与主题列表、`komo memory write <主题> [正文]`、`komo soul edit [正文]`；终端里用 `--agent` / `--bot` 指定 bot。
- 接口：CLI 走 `POST /v1/memory/edit`（`add` / `replace` / `write` / `soul`）、`POST /v1/memory/read`、`POST /v1/memory/forget`；网页仍是 `/v1/bots/{id}/files`、`PUT …/soul`、`POST …/memory`（改为存版本）。§10 的 `documents` 接口留给第 2 步。
- 权限：「别的 bot 消息唤醒的轮次」还没有（等 bot 消息）；定时、监听、任务交回唤醒的 Run 能写自己的 `MEMORY.md` / 主题，不能写 `SOUL.md`（2026-12-15 起能写，见 §5.2）；主动看看、worker 都不能写；读谁都能读。
- 未做：`--shared`、`--until`、`apply`、4 KB 上限、`from` 自动补（分别在第 3、4、5 步）。

第 2–4 步的实际做法与上文的出入：

- **行操作一处**：`add` / `replace` / `forget` / `apply` 都走 `BotFiles::apply_lines`，一次调用多行全成或全不成；结果超上限
  （bot 4096、共享 2048 字节）**且比原来大**才拒绝，删、缩短总能做。`replace` / `forget` 找不到原文时报错里列最像的三行（按共有的相邻字对）。
  去重按「去掉列表符号与行首日期后的正文」：已有同一句只把那一行刷新成新日期。
- **`apply`**：`komo memory apply [--shared]`，stdin 每行一个 JSON（`{"add": …}` / `{"replace": [原文, 新行]}` / `{"forget": …}`）。
- **到期**：`komo memory add --until YYYY-MM-DD` 在行尾补 ` · until: YYYY-MM-DD`；到期日写错或已过拒绝。
  到期的移走不放在 Tidy-up 的模型那一步，而是 Tidy-up 的 10 分钟节拍里对每个 bot 与共享记忆各做一次（Tidy-up 关着也做），作者 `system`、原因「到期」。
  Tidy-up 的提示词目标改成「4 KB 以内（约 60 行）」，并要求原样保留 `· until:`；校验逻辑（行数、1/5）没改。
- **共享记忆**：作用域 `shared`、bot 为空，只有 `MEMORY.md` 与它的 `memory/archive.md`，投影在 `<数据目录>/shared/`。
  系统提示里是 `shared_memory` 段，位置在 `project` 之后、bot 的 `memory_file` 之前（不在 SOUL 紧后，因为 `project` 一直在 SOUL 与 MEMORY 之间）；
  worker、主动看看也带。会话中途在对话外被改，下一轮同 `MEMORY.md` 一样补一条 host 提示。
  权限：终端（用户）与主会话里的 Run 都能写；共享记忆没有主题与 `SOUL.md`。
  「待定」里「bot 直接写还是只提建议」按本稿：用户发起的轮次可直接写。
- **「提升到共享」**：Tidy-up 整理完这个 bot 后，它的 `MEMORY.md` 里有、别的 bot 也有、共享里还没有的事实（按正文比），各算一处
  （去重键 `promote-shared:<正文哈希>`，同一句只做一次）；由这个 bot 自己 `komo memory add --shared` 再 `forget` 自己的那行
  （2026-12-16 起不再挂建议，直接唤醒，见第 6 步「整理认出的挪动」）。别的 bot 里的同一句不动。
- **回执**：`GET /v1/sessions/{id}/memory-changes`，按修订上的 `run_id` 分组（不是 `source_turn`）；`MEMORY.md` 用最长公共子序列算按行的加 / 改 / 忘，
  `SOUL.md` 与主题给前后全文，archive 不单列。网页在每轮回复下面折叠一行，展开逐条、每条可撤销：
  行的撤销是 `POST …/memory {op: "revert", remove, restore, expected}`（不进 archive）；整份的撤销是恢复这一轮之前那一版。
  撤销本身是用户的一版（不带会话），所以回执里那条还在，只在当前页面标「已撤销」。
- **整理撤销**：Home Chat 里的 Tidy-up 摘要没有加按钮（主动说的话不是一轮，挂不上回执），改成摘要后附一句「整理得不对：bot 资料页 → 记忆 → 历史，恢复上一版」；
  修订历史里 Tidy-up 那一版可以看正文、恢复。
- **接口**：§10 的 `documents` 一组都做了（bot 与 `/v1/shared/…` 各一套），`…/{path}/revisions`、`…/{path}/restore` 用通配段拆；
  `GET /v1/bots/{id}/files`、`PUT /v1/bots/{id}/soul` 删了（网页改用 `documents`）；`POST /v1/bots/{id}/memory` 回 `DocumentView`，多了 `revert`。
  `apply` 只在 CLI（`POST /v1/memory/edit` 的 `apply`），网页没有。
- **资料页 · 记忆标签**：SOUL（整份编辑，带期望 revision，冲突时提示、再点一次覆盖）→ 关于用户（折叠、只读，去设置改）→ 每次都带的 `MEMORY.md`
  （用量、日期 / 用户决定 / 来源 / 到期的小标签）→ 用到时查（主题点开就地编辑、换掉的行只读）→ 搜 Hindsight。每份文档都有「历史」：
  看任一版、恢复成新的一版。「履历：12 月 8 件」没做（要按月数事项，和记忆无关）。设置里多了「记忆」一节，是共享记忆整页；
  各 bot 用量一览与 Hindsight 连接没挪（连接仍在「通用」）。

第 6 步（2026-12-10，SOUL 主动更新、改动留痕可撤销）：

- **提示词**：主会话的记忆规则不再写「SOUL 只有用户要求改时才改」，改成：用户说出持久的做事方式、职责范围或汇报方式的变化，
  或同类纠正第二次出现时，当轮 `komo soul edit`（`## Never` 段原样保留，除非用户明确要改），改完一句话告诉用户；单纯的事实仍进 MEMORY。
  worker、主动看看不带这条；定时 / 监听 / 任务交回 / bot 消息唤醒的轮次照旧被 Gateway 拒（`UNATTENDED_SOUL_DENIED`，权限表不变）。
  lean `base` 的预算从 665 提到 715 token。
- **回执**：一轮里 bot 改的走那一轮的记忆回执（`memory-changes`，SOUL 给前后全文、「看对比」「撤销」，原来就有）；
  对话之外用户改的（网页 `PUT …/documents/SOUL.md`、终端 `komo soul edit`）在这个 bot 的主会话放一行 `receipt`（`ReplyReceipt::Soul`，
  `from` 为 `owner_edit`），带 from / to 两个版本，网页沿用整理回执的「详情 / 撤销」：撤销先核对此刻还是 to，再恢复 from，否则报冲突。
  这行不推送（`SaySource::Quiet`）；内容没变的保存不出。网页「历史」里的恢复不出回执（恢复本身就是一版，在历史里看得到）。
- **整理认出的挪动**（「挪进 SOUL」与「提升到共享」；2026-12-16 起不再提建议等采纳）：Tidy-up 的输入多带当前 `SOUL.md`（只读），回复多一个可选的
  `BEGIN SOUL` 块；Gateway 只认整理后 `MEMORY.md` 里逐字还在、`SOUL.md` 里还没有的事实行，最多 5 行，合成一处（去重键 `soul-move:<bot>:<行的哈希>`）。
  这次认出的挪动去掉做过的（键记在 `memory/.tidy-up.json` 的 `moved`，同一句只做一次，最多记 500 个）后：主会话里那条整理记录（`from.builtin = tidy_up`，
  有改动时就是回执那一条）多一段「整理记忆发现 N 处该挪位置，已交给 bot 直接做，做完会说改了什么：」逐条列标题（`data.moves`），没有采纳 / 忽略按钮；
  紧跟着一次唤醒送进主会话（输入 entry `tidy.apply`，算无人值守；请求键 `tidy-apply:<bot>:<键的哈希>`，在 `HANDBACK_KEY_PREFIXES` 里，下次整理与记忆抽取
  不当成用户说的话），正文以 `[唤醒 · 每日整理]` 开头（网页折成一行可展开的小卡），写明「每日整理发现下面这几条该挪，你直接做，不用等用户同意；
  做完用一句话告诉用户改了什么」与每一处的做法（`komo soul edit` + `komo memory forget`，或 `komo memory add --shared` + `forget`）。
  bot 那一轮的记忆回执可看对比、可撤销。唤醒送不进去不记 `moved`，下次整理再交代。`SOUL` 块缺失或写错不算整理失败。
- **补写提示**：首次运行只认空的或与模板一字不差的 SOUL；另加一种「没写完」：有用途但正文（不算空白与 `## Never` 段）少于 120 字、
  没有 `## How I work`。这种 bot 下一次用户发起的主会话轮次开头带一条 host 提示（`komo.soul-fill-in`），让它处理完消息后补写；
  带过就写 `memory/.soul-fill-in.json`，之后不论哪个会话都不再带（写不下来就这次也不带）。

## 13. 待定

- 上限取值：bot 4 KB、共享 2 KB、`SOUL.md` 不设硬上限，是否合适（已按这个实现）。
- 共享记忆让 bot 直接写，还是只能提建议、用户点头才写（已按本稿实现：用户发起的轮次可直接写）。
- 投影文件被直接改时是静默覆盖，还是先把差异当一次「建议」给用户看。
- journal 旧文件是否要导成事项的补充记录（老的结案记录可能没有对应事项）。
- `bot.toml` 是否一并进库（与本设计无关，可以不动）。

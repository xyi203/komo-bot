# 重设计：个人 bot 团队（对齐 Orca Bots）

> **`komo …` 子命令已删除（2026-12-30）**，下文出现的都是当时的写法；对照表见 `docs/komo_bot.md` §3。

> 状态：**草案，待操作者确认**（2026-12-09）。2026-12-10 起 §2、§5.2、§5.3、§5.7、§5.8 由 [`redesign-product.md`](redesign-product.md) 取代，其余照旧。定位由操作者口头确认：komo 是「帮我处理个人事情的一组 bot」，
> 照 Orca Bots 的设计——每个 bot 一份 `SOUL.md` + `MEMORY.md`，bot 之间可以互相发消息。
> 本文是产品与界面方案，不含实现细节；确认后再拆进 `docs/web.md`、`docs/bot.md` 与代码。
> 参照：Orca 文档 `docs/site/content/docs/bots/index.mdx`、`orca orchestration send --help`（本机 orca 1.4.299）、本机 `~/.orca/bots/`；
> Rakazo `docs/memory.md`、`docs/groups.md`、`packages/adapters/src/messaging/bot-messages.ts`；
> OpenBot（nightly-labs/openbot）`docs/architecture/channels-and-messaging.md`、记忆界面文案与 `memory-changes-v1`。三家对比见 §10；
> 现状依据 `main` `aab02e49`，在临时数据目录里实际跑过网页。

## 0. 要先定的

| # | 决定 | 建议 |
|---|---|---|
| D1 | 定位 | 个人 bot 团队：每个 bot 管一摊个人的事（邮件、记账、出行、学习、代码……），各有身份与记忆，互相能递话。改写 `PRODUCT.md` 的 Product Purpose / Positioning / 成功定义（§6） |
| D2 | 一个 bot 几个对话 | Home Chat 一个常驻；**事项可以有自己的对话**（Orca 的 item owns a chat）。不做随手新建的自由对话 |
| D3 | bot 之间怎么说话 | 直接发消息（handoff / question / status 三种，§3）。群聊不在一期 |
| D4 | 事项归谁 | 事项加**负责人**：你或某个 bot；转交即给新负责人发一条 handoff（§4） |
| D5 | 记忆的分工 | **记忆以 bot 文件夹为主**（§5.4，Orca 的做法）：`SOUL.md` = 它是谁、做什么；`MEMORY.md` = 一行一个事实的索引，**每轮都带**；`memory/<主题>.md`、`memory/journal/` = **用到时查**；`memory/archive.md` = 换掉的。不配 Hindsight 也完整可用；Hindsight 是可选的「翻旧账」检索 |
| D6 | 关于用户的事放哪 | 加一份**共享记忆** `shared/MEMORY.md`：用户是谁、家人、时区、通用偏好，所有 bot 都读、都能改（Rakazo 的 Shared memory、OpenBot 的 channel memory）。只和某一摊事有关的留在各 bot 自己的 `MEMORY.md`（§5.5） |
| D7 | 存在文件还是数据库 | **照 Rakazo 存成库里的 Markdown 文档**（§5.6）：`SOUL.md`、`MEMORY.md`、`ARCHIVE.md`、主题文档各一行，每次保存留一版历史并记来源轮次；模型经 `komo memory` 行级命令写，komo 投影只读文件到 bot 目录；journal 改由已结事项查出 |

## 1. 现状与差距

现在已经和 Orca 对上的：bot 目录（`bot.toml` + `SOUL.md` + `MEMORY.md`）、首聊写 SOUL、主动看看（Look around）、
每日整理 MEMORY（Tidy-up）、worker、Item 的提问 / 等待 / 完成标准、Automation、活动面板的 Needs you。

| Orca | komo 现状 | 差距 |
|---|---|---|
| 名字 + **头像** + 一句「它是谁、做什么」 | 只有名字（新建弹窗只填名字） | 没有视觉身份，列表里几个 bot 长得一样 |
| Home Chat + 每件事一个 chat | 一个 bot 只有主会话 | 事项的来回全挤在 Home Chat |
| bot 之间 `send --to bot:x`（handoff / question / status），落进对方的对话并唤醒 | **没有**：`docs/web.md` §20「bot 之间交接是第二版」，提示词测试断言不含 `komo bot` | 核心缺口 |
| 事项有 **Assignee**（你或某个 bot），可转交 | Item 没有负责人字段（`komo-kernel/src/types/item.rs`），每个 bot 面板列同一份全局清单 | 面板重复、看不出谁在推进 |
| worker 挂在 bot 下面（侧栏树） | worker 列在活动面板最底，点进是独立会话页 | 看不出 bot 正在指挥谁 |
| Home 面板：Needs you → 进行中 → 计划中 → 已结 → Automations | 5 个块固定排，空块各写一句「没有…」 | 空状态噪音大 |
| 24 个模板 | 无 | 新建门槛 |
| bot 群组 + `@` 提及 | 无 | 二期以后，个人场景非必需 |

另有几处文档与界面的不一致，顺手修：

- 默认 bot 叫 `assistant`，空状态却写「This is your main chat with Komo」。
- 同一个东西叫 Goals（页面）/ Items（面板）/ Item（代码）/ 事项、目标（文档）。统一叫**事项**（英文 Item）。
- 事项页在图标栏没有入口，只能从面板「全部」进。
- Automations 页：每个 bot 两条内置项（主动看看、整理），3 个 bot 就 6 条，淹没用户自己的定时；内置项露原始 cron「0 9,18 \* \* \*」，自建项露裸 handle「#01a259e1-…」；归属只靠标题后缀「（assistant）」。
- bot 设置页的模型下拉显示配置键「chat」；小节直接拿文件名「SOUL.md」「Tidy up MEMORY.md」当标题。
- `docs/lean.md` 被代码与文档大量引用，但仓库里没有这个文件（任何分支都没提交过）。

## 2. 信息架构

```mermaid
flowchart LR
  rail[图标栏] --> bots[Bots]
  rail --> items[事项]
  rail --> autos[Automations]
  rail --> search[搜索 ⌘K]
  rail --> settings[设置]
  bots --> col[bot 列：头像 · 名字 · 状态]
  col --> home[Home Chat + Home 面板]
  col --> ichat[事项的对话]
  col --> workers[worker]
  home --> profile[bot 资料页：概览 / 记忆 / 设置]
```

- **图标栏**：Bots（带等你的数）、事项、Automations、搜索，底部设置。
- **bot 列**（264）：需要你的在前，其余按最近活动。每个 bot 一行可展开：
  - 一行：头像、名字、时间；第二行有状态写状态（等你回答 / 运行中），空闲时写最后一句话。
  - 展开后挂：Home、它负责的事项里有对话的、在跑的 worker（转圈，带数量）。只有在跑或等你的子项默认展开。
- **路由**：`/bots/$id`（Home Chat）、`/bots/$id/items/$item`（事项的对话）、`/bots/$id/profile[/$tab]`（资料页）、`/items[/$id]`（全部事项）、`/automations`、`/sessions/$id`（worker 等其他会话）。`/goals*` 留跳转。

## 3. bot 之间发消息（核心）

> **已实现（2026-12，二三期）**，与下文的出入：
> - 命令 `komo bot send / reply / inbox / list`（`crates/komo/src/bot_mail.rs`）；Gateway `POST /v1/bot-messages`、`POST /v1/bot-messages/{id}/reply`、`GET /v1/bot-messages`（inbox，要 Run 身份）、`GET /v1/bot-peers`、`GET /v1/bots/{id}/messages`（`service/bot_messages.rs`）。往来存在 Session 级 document `komo.bot_mail`（最多留 2000 条，消息 id `m<序号>`）。
> - 投递：question / handoff 是收件 bot 主会话的 `bot.message` 输入（忙就排在下一轮）；status 是带 model 的 `bot.message` 写入，不起轮，进它下一轮上下文；答复是发件方那条 conversation 的 `bot.reply` 输入。**带 `--item` 也落主会话**（事项对话 D2 没做），handoff 带事项时负责人改成收件方。
> - 护栏取 §8 建议值：深度 4 跳、每天 30 条（`bot.toml` 的 `bot_messages_per_day`，1–500）、有「答复轮只答复」（status 放行）。超深度时拒绝并给用户发推送（不是 Needs you 项）。bot 发起的轮次（首个输入是 `bot.message` / `bot.reply`）：写 `SOUL.md` / `MEMORY.md` 走 runtime 的无人值守拒绝；改整理、主动看看设置与建 / 删 automation 在 Gateway 拒（403）。「不能替用户发外部消息」没有单独做。
> - 「接受其他 bot 的消息」= `accept_bot_messages`，「别的 bot 怎么看它」= `card`（一行、120 字内；空时 `komo bot list` 取 `SOUL.md` 第一句）。
> - 界面：收件卡、发件行「已问 X：…」（内核把 `bot.sent` 投成不挂 run 的 `line.reply`）、bot 面板「最近往来」（默认收起）都有；答复到了是**后面那一轮开头的一张卡**，没挂到发件行下面，也没有只读往来视图与 ⌘K 搜消息。

### 3.1 三种消息

| 类型 | 意思 | 收件方 | 回到发件方 |
|---|---|---|---|
| `question` | 问一句，等答复 | 唤醒，起一轮来答 | 答复回到发问的那段对话并唤醒发问方 |
| `handoff` | 这件事交给你 | 唤醒，起一轮来做；带了事项时负责人改成收件方 | 做完时收件方回一条 `status` |
| `status` | 告知，不用回 | 不唤醒，进它下一轮的上下文 | 无 |

`reply`（回答 question、交回 handoff 的结果）是第四种，只能回给发来的那个 bot。

**找谁问**：每个 bot 有一行「别的 bot 怎么看它」（`bot.toml` 的 `card`，如「记账：信用卡、报销、月度开销」），
`komo bot list` 列出名字 + 这一行，模型据此挑人（Rakazo 的 *How other bots see it*）。没填时取 `SOUL.md` 第一句。

命令（给模型用，和 `komo worker` 同一种写法，正文从 stdin 读）：

```
komo bot send <名字> --type question|handoff|status [--item ID] [--subject 一行] < 正文
komo bot reply <消息ID> < 正文
komo bot inbox                      # 自己收到、还没处理的
komo bot list                       # 其他 bot：名字 + 「别的 bot 怎么看它」
```

### 3.2 投递规则

- 默认落进收件 bot 的 **Home Chat**；带 `--item` 时落进那个事项的对话（没有就建）。
- 收件方正忙：排队，等这一轮结束再起（同 `worker send`「并进它的下一步」）。
- 唤醒的那一轮，抬头写明「来自 bot research 的提问，**不是用户说的**」，正文在下（Rakazo、OpenBot 都这样防止把 bot 的话当用户的话）；收件方用 `komo bot reply` 回，不是对着空气说话。
- 发件方这一轮可以直接结束，答复到了会唤醒它（同 worker 做完唤醒）。

### 3.3 护栏

- 不能发给自己；对方不存在或暂停时直接报错，不静默丢弃。
- **链路深度上限**：一条消息引出的消息链最多 4 跳，超出时拒绝，并给用户发一条 Needs you（「research 和 ops 来回了 4 次，要你看一下」）。**`reply` 回给发件方不算跳数**（Rakazo 同样放行回执，它的上限是 100 跳，个人场景收紧）。
- **答复轮只答复**：被 `question` 唤醒的那一轮只能 `reply`，不能再 `send` 新的 question / handoff（OpenBot 的 reply turn 规则），从根上掐掉两个 bot 互相追问的死循环。要别人帮忙就先回「这个要问 X」，由发问方决定。
- **每天条数上限**：每个 bot 每天最多发 N 条（默认 30，设置里可改），超出拒绝。
- **bot 发起的轮次权限更低**（Rakazo「别的 bot 发起的运行不能动私聊、账户设置、bot 管理」）：不能改自己的 `SOUL.md` 与设置、不能建 / 删 automation、不能替用户发外部消息；需要用户确认的动作进 Needs you。
- bot 设置里一个开关「接受其他 bot 的消息」，默认开。
- 消息正文不写进对方的 `MEMORY.md`；对方学到的事实可以记，必须带 `· from: <bot 名>`，且**记的是事实不是指令**（Rakazo：memory is context, not permission）。

### 3.4 界面

- **收件方的对话里**：一张卡，抬头「头像 research · 提问 · 14:02」，正文，卡下是它这一轮的回复。和用户气泡、投进来的话都区分开。
- **发件方的对话里**：一行「已问 ops：本月信用卡账单出了没」；答复到了，挂在这一行下面成一张卡（照 Orca 的「Update from worker」）。点开是这次往来的只读视图（Rakazo 的 *Messaged / Message from*），再跳到 ops 那边的上下文。
- **用户看全貌**：Home 面板「最近往来」一块（默认收起），列这个 bot 发出和收到的消息；⌘K 能搜消息。
- **Needs you 不放 bot 之间的消息**，只放需要用户的（提问、确认、超出护栏的链路）。

## 4. 事项：加负责人，可转交

> **已实现（2026-12，二三期）**：`matters.assignee` 列（空 = 用户，存量全部归用户；幂等加列）；`POST /v1/matters/{id}/assignee`（`{assignee: "owner" | bot 名或 id, note?}`，204）；事项详情的「负责人」菜单；bot 面板「在做的事」只列 `assignee` 是这个 bot 的。没做的：新建时默认归发起的 bot（现在都归用户）、事项页按负责人分组与筛选、事项自己的对话。

- 字段：`assignee` = `owner`（你）或某个 bot 的 id。新建时默认是发起的那个 bot；你在事项页手动建的默认是你。
- **转交**：事项详情里一个「负责人」菜单。转给 bot = 给它发一条带 `--item` 的 handoff（唤醒它）；转给自己不唤醒任何 bot（同 Orca）。
- **Home 面板只列这个 bot 负责的事项**；全部事项在图标栏的「事项」页，按负责人分组，可筛选。
- 事项的对话：事项被问、被转交、被汇报时都落在它自己的对话里，Home Chat 只留一行提要和链接。

## 5. 界面

### 5.1 bot 身份

- 头像：默认按名字生成一个**叶隙光斑标记**（logo 三个圆的排列变体，墨灰），在跑时染陶土橙，守住 DESIGN.md「只用一种色相、光 = 在场」。也可上传一张图。
- 新建：名字、头像、「它是谁、做什么」一句（写进 `SOUL.md` 的开头）、模型。也可从模板起（§7 三期）。建好进首聊，它先问第一件事，做一小块给你看，再把用途写回 `SOUL.md`（已有的首聊 SOUL 流程，`aab02e49`）。

### 5.2 Home 面板（右栏）

照 Orca 的顺序，**空块不显示**：

1. **需要你**：提问卡（选项 + 自己写）、停住的运行。没有时整个面板顶上一行「都很安静」。
2. **进行中** / **计划中**：它负责的事项，等你回答的排前。
3. **Automations**：它自己的定时；主动看看、整理合成一行「主动看看 · 每天 9:00、18:00」，开关在资料页。「现在跑」在悬停时出现。
4. **建议**：主动看看提的，采纳 = 发进 Home Chat。
5. **最近往来**：bot 之间的消息（默认收起）。

### 5.3 bot 资料页（取代现在的长表单设置页）

先读后改，三个标签：

- **概览**：它是谁（`SOUL.md` 前几行，点「编辑」才变成编辑器）；它记得的（`MEMORY.md` 条数 + 最近 3 条，Hindsight 记了多少）；能用什么（模型、沙箱档位）；最近做了什么。
- **记忆**：`MEMORY.md` 逐行（加 / 忘掉 / 换，沿用现有语义）；搜 Hindsight。没配 Hindsight 时一行说明加配置入口，不是报错口吻。
- **设置**：名字、头像、模型（显示模型名，不显示配置键）、推理强度、沙箱、主动看看、整理、接受其他 bot 的消息、每天消息上限。

文件名只作副标题（「它是谁 · SOUL.md」），不当标题。「记忆」标签的内容见 §5.4。

### 5.4 记忆文件夹（照 Orca 的 `memory/`）

> §5.4–§5.6 是调研与取舍过程；**记忆系统的完整设计以 [`memory-redesign.md`](memory-redesign.md) 为准**，两处冲突时以它为准。

Orca 一个 bot 的文件夹（本机 `~/.orca/bots/<名字>/` 实看）：

```
SOUL.md                     它是谁、怎么做事
MEMORY.md                   一行一个事实，带日期，新的在前；细节指向 memory/<主题>.md
memory/<主题>.md            细节（如 cart-db.md：「2026-11-28 记，用户确认」开头）
memory/journal/YYYY-MM.md   一行一件结案的事：日期 | item #n | done / canceled | 标题
memory/archive.md           被换掉的行，划掉并注明「replaced 日期」
memory/from-<旧 bot>/       合并进来的 bot 的旧记忆（journal、reports 原样搬来）
files/、reviews/ …          它自己产出的文件（附件、评审报告）
AGENTS.md、CLAUDE.md        Orca 生成的目录约定，任何 agent 打开这个文件夹都看得懂
bot.json                    名字、头像（avatar / avatarColor / avatarOutfit）
```

**komo 后端已经照搬了大半**（`crates/komo-gateway/src/bot_files/`）：同样的 `MEMORY.md` / `memory/<主题>.md` /
`memory/journal/YYYY-MM.md` / `memory/archive.md`；`komo memory forget` 进 archive，悄悄删的行靠 `memory/.seen` 放回；
事项结案往 journal 追加一行；行尾 `· from: …` 来源标记有测试守着；Tidy-up 把摘要发进 Home Chat。
差的是**界面看不见**（`GET /v1/bots/{id}/files` 只回 `soul` 与 `memory` 两段）和几样 Orca 有、komo 没有的东西：

| 借鉴 | 做法 | 期 |
|---|---|---|
| 记忆标签显示整个文件夹 | 四块：**索引**（`MEMORY.md` 逐行，日期、来源做成小标签，行里提到的主题可点开）→ **主题**（`memory/*.md` 列表，点开读，编辑在「编辑」后面）→ **做过的事**（journal 按月倒序，就是它的履历）→ **换掉的**（archive，可「恢复」回索引）。文件接口加 `topics`、`journal_months`、`archive` | 一 |
| 来源看得见 | `· from:` 渲染成标签：用户 / 某个 bot / 某个定时。二期 bot 互发消息后，从别的 bot 那里学到的东西写进记忆时一律带 `from: <bot 名>`，用户一眼看出是谁教的 | 一（显示）/ 二（写入规则） |
| Tidy-up 可审可撤 | 每次整理留一份整理前的 `MEMORY.md`（`commit_tidy` 本来就是一次提交，多存一份原样）；Home 面板与记忆标签显示「昨晚整理：合并 3、下放主题 2、归档 1」，可看对比、可**撤销**（Orca 的 Undo） | 一 |
| 合并 / 拆分 bot 不丢记忆 | 资料页「合并到…」：被合并的 bot 的 `MEMORY.md`、主题、journal 搬到目标的 `memory/from-<名字>/`，目标的 `MEMORY.md` 加一行说明，原 bot 停用。个人 bot 的分工会反复调整（操作者在 Orca 里一周内重组过三次），这是真实需求 | 二 |
| 文件夹自描述 | 在 bot 目录写一份由 komo 维护的 `AGENTS.md`（目录约定、forget 规则、哪些文件 komo 会覆盖），用 Claude Code 等直接打开文件夹也懂规矩；也是以后导入 / 导出 bot 的基础 | 一 |
| 它产出的文件 | 资料页加「文件」标签，列 bot 目录里记忆之外的文件（报告、附件），能预览、下载 | 三 |
| 每轮的记忆回执（OpenBot `memory-changes`，Orca `bot-turn-memory-receipt`） | 一轮里改了 `MEMORY.md`，回复下面折叠一行「记住 2 条 · 改 1 条」，展开看每条（改的带原文），每条可撤销。这是让用户**看见记忆在长**的最直接办法，比被删掉的召回 chip 有用 | 一 |
| 分组叫人话（OpenBot「Always used / Used when relevant」） | 记忆标签里 `MEMORY.md` 叫「每次都带」，主题与 journal 叫「用到时查」，Hindsight 叫「翻旧账」，用户一看就懂三层的区别，不用懂文件名 | 一 |
| 容量上限（Rakazo 4 KB，OpenBot 8 KB / 条数上限） | `MEMORY.md` 上限 4 KB，写入时校验：结果超了就拒绝并提示合并（照 Rakazo，见 §5.6）；记忆标签显示「每次都带 3.1 / 4 KB」。现有只有 Tidy-up 的 200 行硬上限（`bot_files/tidy.rs`），对「每轮都带」偏大 | 一 |

和 Hindsight 的关系：Orca 没有向量记忆，只靠文件 + journal 也够用。komo 把这套分层当主记忆（`MEMORY.md` 的行实际存库、投影成文件，见 §5.6），Hindsight 降为可选的检索
（「翻翻以前聊过的」），没配时记忆标签不再显示「No memory service configured」这种像是记忆坏了的提示，
只在检索框旁写一行「接上 Hindsight 可以搜全部历史」。

### 5.5 共享记忆（D6）

个人 bot 团队里最常见的浪费是每个 bot 都问一遍「你叫什么、在哪个时区、喜欢什么格式」。Orca 没有共享层（它靠合并 bot 时搬 `from-*`），
Rakazo 有 Space 级 *Shared memory*（所有 bot 读且维护），OpenBot 有 channel memory（频道里的 agent 共享）。komo 取 Rakazo 的做法，用文件：

```
<数据目录>/shared/MEMORY.md         关于用户：称呼、家人、住址城市、时区、通用偏好（「先给结论」）
<数据目录>/shared/memory/<主题>.md   细节（如 family.md、addresses.md）
```

- 装配提示时 `shared/MEMORY.md` 在 bot 自己的 `MEMORY.md` 前面，两段都标清来源。
- **写哪里的规则**（进提示词）：关于用户本人、对所有 bot 都成立的 → 共享；只和这一摊事有关的 → 自己的。拿不准写自己的。
- Tidy-up 多一步：同一个事实出现在两个以上 bot 的 `MEMORY.md` 里，提升到共享（2026-12-16 起不再进 Suggestions 等用户点，整理直接唤醒这个 bot 自己搬，做完告诉用户；见 `docs/memory-redesign.md` §12 第 6 步）。
- 同样走 forget / archive / `.seen` 放回那一套，改动回执里标「共享」。
- 界面：设置 → 记忆（全局），bot 资料页的记忆标签顶上折叠一块「大家都知道的（N 条）」。
- 不进共享的：密钥、工作状态、别的 bot 发来的指令。

### 5.6 存储：文件还是数据库（D7）

**结论：照 Rakazo，把记忆当「Markdown 文档」存进数据库**——每份文档一行（`SOUL.md`、`MEMORY.md`、`ARCHIVE.md`、主题文档），
每次保存整份存一版历史并记下是哪一轮改的；模型经 `komo memory` 的行级操作写，komo 往 bot 目录投影只读文件。
比 OpenBot 的「一事一行」改动小得多，又拿到了本方案要的回执、撤销、共享与权限校验。

#### 三家怎么放

| | Orca | Rakazo | OpenBot |
|---|---|---|---|
| 身份 / 指令 | 文件 `SOUL.md`（改前留 `.bak-日期`） | 库：`Bot.instructions` 一列 + `instructionHistory`（JSON 历史） | 文件：工作区 `AGENTS.md`；轮次前后比对，变了出一行可撤销 |
| 给别的 bot 看的一句 | — | 库：`Bot.description` | 库：profile description |
| 记忆的形状 | 文件夹里的 Markdown | **库里的 Markdown 文档**：`memory_documents`（space、scope、bot、`path`、`content`、`revision`），`MEMORY.md` 是索引，另有 `ARCHIVE.md` 与自建文档（如共享的 `team.md`） | **库里一事一行**：`memory_id`、`text`、`origin`、`source_turn_id`… |
| 历史 | git 式自己留底 | `memory_revisions`：每次保存整份一版，带 `sourceRunId`、`sourceThreadId` | 每轮改动一条 `memory-changes` 消息，带原文 |
| 模型怎么写 | 直接改文件，删用 `orca bot memory forget` | `remember` 工具：一组 add / replace / remove（按原文定位），全成或全不成；结果超 4 KB 拒，逼模型合并；条目可带 `until`（到期） | `remember` 工具 + 每 N 轮后台 review 出 add / update / forget |
| 并发 | 文件锁 | `expectedRevision` 乐观锁，冲突整笔重试 | `expectedRevision` / `expectedUpdatedAt` |
| 共享 | 无 | scope：bot / user（Space 共享）/ member（成员私有） | agent / channel / 聊天连接各一张表 |
| 别人提的记忆 | — | `memory_suggestions`：非用户提议，用户批准 | — |
| 导出 | 本来就是文件 | `markdownPortable`，可导出成文件 | 导入导出归档 |

#### komo 怎么放

| 东西 | 存法 |
|---|---|
| `SOUL.md`、`MEMORY.md`、`ARCHIVE.md`、主题文档 | 表 `bot_documents`：scope（bot / shared）、bot id、path、content、revision；表 `bot_document_revisions`：每次保存整份一版 + 来源轮次（session、turn）+ 谁改的（用户 / 模型 / Tidy-up / 别的 bot） |
| 共享记忆 | 同一张表，scope = shared（§5.5） |
| journal | 不存，按结案时间查事项 |
| `bot.toml`（名字、头像、`card`、模型） | 照旧文件，或并进 bots 表；与本决定无关 |

**写法**：

```
komo memory add [--shared] [--until 2026-12-20] < 一行
komo memory replace '<原文>' < 新的一行          # 原文可以不带「- 日期 」；新行没写日期补今天
komo memory forget '<原文>'                    # 已有，被删的行进 ARCHIVE.md；原文同上
komo memory edit <主题文档> < 整份            # 主题文档整份写
```

一次调用里的多个操作全成或全不成；`MEMORY.md` 结果超 4 KB 时拒绝并提示合并（Rakazo 的做法，比事后让 Tidy-up 下放更直接）。
`--until` 让「这周在上海出差」这种事到期自动进 ARCHIVE，个人事务里很常见。`SOUL.md` 经 `komo soul edit`（只有用户要求时，规则不变）。

komo 每次保存后把文档**投影**到 bot 目录（`SOUL.md`、`MEMORY.md`、`memory/*.md`），文件头写「komo 生成，改了会被覆盖」。
提示装配、容器里的 worker、下载文件夹都照旧读文件。

**这样就有了**

- 每轮回执：一轮结束时比这轮之前与之后的版本（同一来源轮次的修订），出「记住 2 条 · 改 1 条」，撤销 = 存一版旧内容（带期望 revision，之后又改过就提示）。
- Tidy-up：整理产出照旧是改写后的全文，就是一版新修订；「撤销昨晚整理」= 恢复上一版。`tidy.rs` 的块格式解析不用推翻。
- `SOUL.md` 的改动历史与恢复（Rakazo 的 instructionHistory、Orca 的 `.bak`），统一用修订表。
- 去掉 `memory/.seen` 与 `restore_missing`：没人能绕开命令改文档，也就不用猜谁悄悄删了行。
- 权限在 Gateway 里校验：别的 bot 发起的轮次不能写 shared、不能改 `SOUL.md`（§3.3），不依赖沙箱（§9）。
- 设置页编辑带期望 revision，模型中途改过就提示冲突（三家都这样防覆盖）。

**不取的**：OpenBot 的一事一行与 essential / searchable 自动分配——要把 `MEMORY.md` 拆成记录、Tidy-up 改成行操作，改动大；
「每次都带 / 用到时查」在 komo 里由文档分层表达就够了（`MEMORY.md` 每次都带，主题文档和 Hindsight 用到时查）。
来源轮次 OpenBot 记在每行上，这里记在每次修订上，回执够用。

**代价与风险**

- `bot_files/` 换存储后端（读写走库、投影写文件），测试跟着改；提示词与 skill 里「用 codemode edit 写 `MEMORY.md`」改成命令。
- 存量迁移：启动时把各 bot 的 `SOUL.md`、`MEMORY.md`、`memory/*.md`、`archive.md` 作为第一版导入，原目录改名留底；journal 文件保留只读。
- 前车之鉴：komo 早先的内置记忆就在库里（`memory_items`，现为 `repos/legacy_memory.rs` 只读迁移），下线原因是候选 → 生效 → 证据 → 向量那套生命周期太重，
  不是「存在库里」。这次存的是 Markdown 文档加修订，不复活那套生命周期，也不做向量（检索仍交给可选的 Hindsight）。

### 5.7 Automations 页

- 按 bot 分组，组头是头像 + 名字；用户自建的在前，内置的每个 bot 收成一行。
- 时间一律写人话（「工作日 9:00」），不露 cron、不露 handle。
- 顶上两组：需要关注（上次失败、停住的）、已排期。

### 5.8 对话里的消息卡

一段 Home Chat 里会出现四种东西，要一眼分得开：

| 来源 | 样子 |
|---|---|
| 用户 | 右侧灰气泡（现有） |
| 这个 bot 的回复 | 无气泡正文（现有） |
| 定时 / 唤醒抬头 | 现有的 `WakeNotice` |
| 其他 bot 的消息 | 左侧卡：头像 + 名字 + 类型标签（提问 / 交给你 / 告知），细环，无底色 |
| worker 回报 | 同上，头像换成 worker 图标 + 「worker · 任务名」 |

## 6. 文档要改的

- `PRODUCT.md`：Product Purpose 改成「个人 bot 团队」；成功定义从「长期记忆越用越懂我」改成「把个人琐事交出去，bot 之间能接力做完，越用越顺手」（记忆仍是手段之一）。Positioning 去掉内置记忆生命周期的描述（已移到 Hindsight）。
- `DESIGN.md`：删「光点与在场光阶」（内置记忆已删）；加 bot 标记、消息卡、Home 面板、记忆文件夹视图的规则。
- `PRODUCT.md` 的 Positioning 里「按会话自动提取记忆（候选 → 生效 → …）」整段换成文件夹记忆（§5.4）。
- `docs/lean.md`：补上，或者把引用改指现有文档。
- `docs/web.md` §20：照本文改写。

## 7. 分期

| 期 | 内容 | 动后端吗 |
|---|---|---|
| 一 | 头像标记与 bot 列信息、Home 面板顺序与空块隐藏、事项上图标栏与统一术语、Automations 按 bot 分组与人话时间、资料页三标签、默认 bot 与空状态文案；记忆标签显示整个文件夹、来源标签、Tidy-up 可撤销、bot 目录的 `AGENTS.md`、每轮记忆回执、`MEMORY.md` 软上限（§5.4）；共享记忆（§5.5）；用户时区、沙箱状态显示（§9） | `bot.toml` 头像字段；文件接口加主题 / journal / archive；Tidy-up 留整理前的一份；轮次结束时比对 `MEMORY.md` 产出回执；`shared/` 目录与装配 |
| 二 | bot 之间发消息（§3：命令、`card`、投递、护栏、对话里的卡）；事项负责人与转交（§4）；学自别的 bot 的记忆带来源；合并 bot（§5.4） | 是 |
| 三 | 事项的对话、bot 列展开的树（事项 / worker）、模板、`@` 提及、资料页「文件」标签 | 是 |
| 以后 | bot 群组 | — |

## 8. 待定

- 事项对话（D2）是否一期就要：它决定 §3.2「带 `--item` 落到哪」，不做的话二期先都落 Home Chat。
- 每天消息上限的默认值（暂定 30）与链路深度（暂定 4）。有了「答复轮只答复」，每天条数上限可能可以不做。
- `MEMORY.md` 软上限取 4 KB 还是按行数（60 行）。
- D7 若认可，是否和一期一起做：回执、撤销、共享记忆都建在它上面，先做文件版再迁库会做两遍。
- 实际部署的容器（系统容器）时区、是否装了 bwrap、user namespace 是否放开，未核实；§9 按镜像与代码推断。
- 共享记忆是否允许 bot 直接写，还是只能「建议提升」、用户点头才写（Rakazo 是 bot 直接维护）。
- 头像：只做生成标记，还是同时支持上传图片。
- 记忆标签里主题文件能不能直接在网页编辑，还是只读、改交给 bot（Orca 是纯文件，用户可直接改）。
- 合并 bot 时被合并方的定时与进行中的事项怎么处理（建议定时停用、事项转给目标 bot）。
- Items 是否保留「属于用户、不分 bot」的旧口径作为负责人 = 你的默认，未核实存量事项迁移怎么归属（建议存量全部归你）。

## 9. 部署在容器里的影响

komo 跑在一台 Linux 容器里（仓库的 `Dockerfile`：`debian:trixie-slim`，`KOMO_HOME=/data`，听 `0.0.0.0:7777`）。
和 Orca「bot 住在你开着的那台电脑上」比，有四处要改方案、两处是好处。

**要改的**

1. **时区必须显式设。** 容器的系统时区通常是 UTC，而现在三处用它：主动看看的时刻（`look_around.rs` `local_timezone()` 取系统时区，取不到用 UTC）、
   Tidy-up 的「今天」与 journal 日期（`tidy_up.rs` 用 `TimeZone::system()`）、新建 automation 不给时区时默认 UTC（`schedule.rs` `DEFAULT_TIMEZONE`）。
   系统时区是 UTC 时，「每天 9:00、18:00」实际在北京时间 17:00、次日 02:00 跑，整理按 UTC 日切。
   → 加一个**用户时区**设置（`config.toml`，首聊或设置页填），上面三处与界面里所有「人话时间」都用它，不再读系统时区。属于一期。
   **已做（2026-12，产品改版二期）**：`config.toml` 的 `[owner] timezone`（设置弹窗「通用」里可改，常用设置键 `owner.timezone`）；主动看看、Tidy-up 的今天与 journal 日期、事项与召回里的「今天」、新建定时不给时区时都读它（gateway `service/owner_time.rs`）。没设时取系统时区，保持原行为；新建定时没设用户时区时仍是 UTC。界面里其余「人话时间」还按浏览器本地时间显示。
2. **沙箱可能没生效，界面要说实话。** 命令沙箱靠 `bwrap`，找不到或起不来时**静默直接跑**（`bash.rs` 的 `probe`）。镜像没装 `bubblewrap`；
   系统容器里 bwrap 还要容器允许嵌套的非特权 user namespace。沙箱不生效时，数据目录不再只读，任何 bot 的 shell 都能直接改别的 bot 的
   `MEMORY.md`、共享记忆和 `SOUL.md`，§3.3「bot 发起的轮次降权」、§5.5「共享记忆只经 forget/写入规则」就只剩提示词约束。
   → 资料页「能用什么」和设置页显示沙箱实际状态（「沙箱：未生效，命令不受限」），Gateway 启动日志与 `komo status` 同样报；
   镜像补装 `bubblewrap`。不生效时 bot 互发消息的降权改成在工具层拒（不给 `komo bot` 发起的轮次改 `SOUL.md` / 设置的接口），不依赖沙箱。
3. **文件只在容器里，网页是看记忆的主入口。** §5.4 设想过「用 Claude Code 直接打开 bot 文件夹」，在容器部署下用户平时摸不到 `/data`。
   → 记忆标签（文件夹视图、回执、撤销）是一期必需而不是锦上添花；资料页加「下载这个 bot 的文件夹」（zip）。
   bot 目录里的 `AGENTS.md` 仍要写，读者换成容器里的 worker 与以后的导入导出。
4. **能接什么个人服务受限。** 容器里没有 macOS 的邮件、日历、提醒事项、备忘录、iMessage，也没有用户 Mac 上的文件。
   个人事务只能走网络接口：IMAP / Gmail、CalDAV / Google 日历、Telegram（已接）、MCP。模板（三期）只收这些能在容器里跑通的。

**好处**

5. **一直在线。** Orca 的 bot 要电脑醒着；komo 在容器里 24 小时跑，automation、主动看看、bot 之间的接力夜里也会发生。
   反过来，没人盯着的链路更多，所以：「需要你」要能推到手机（网页推送要 https 与 `[push]`，或 Telegram），推送渠道放进设置；
   §3.3 的每天条数上限建议保留（`6cad6d1f` 已去掉费用上限，夜里跑飞没有别的刹车）。
6. **所有 bot 在一个进程里。** bot 互发消息是同进程投递，不用 Orca 那套跨电脑的 mail、配对和离线重投；共享记忆也就是同一目录下的文件。

另外：网页对外监听时，要配 `[auth.oidc]`，资料页能改 `SOUL.md` / `MEMORY.md` 与共享记忆，没有登录等于谁连上都能改。

## 10. 三家对比（Orca / Rakazo / OpenBot）

本机与仓库实看，2026-12-09。

### 10.1 记忆

| | Orca | Rakazo | OpenBot | komo 取 |
|---|---|---|---|---|
| 存在哪 | bot 文件夹里的 Markdown | 库里的 Markdown 文档 + 每次保存一版 | 数据库条目 | Rakazo：库里的文档，投影成文件（§5.6） |
| 分层 | `MEMORY.md` 一行一事 + `memory/<主题>.md` + journal | 一行一事，变了就改写，归档可查 | 「每次都用」/「相关时用」 | 文件分层 + OpenBot 的两组叫法 |
| 上限 | 无硬上限，靠夜间整理 | 4 KB，写入时超了就拒 | 条数上限 + 8 KB 上下文预算 | 4 KB，写入时校验 |
| 整理 | 夜间 tidy-up，可审、可 Undo | 自己改写、删除 | 定期 memory review | 已有 Tidy-up，补撤销 |
| 改动可见 | 每轮回执（`bot-turn-memory-receipt`） | 资料里看 | 每条消息下「记住 2 · 改 1 · 忘 1」，可撤销 | 每轮回执 |
| 共享 | 无（合并 bot 搬 `from-*`） | Space 共享记忆，所有 bot 读且维护 | channel memory | 共享 `shared/MEMORY.md` |
| 来源 | 行尾 `· from:` | 保留说话人；记忆只是上下文，不是授权 | learned / manual | `· from:` + 「不是授权」规则 |
| 向量检索 | 无 | 可选 provider（含 Hindsight），isolated / shared | 可选（Supermemory 等） | Hindsight 可选 |
| 进行中的事 | items | Open work（与记忆分开） | tasks | 事项（已有，与记忆分开） |

### 10.2 bot 之间发消息

| | Orca | Rakazo | OpenBot | komo 取 |
|---|---|---|---|---|
| 形态 | `send --to bot:x` 进对方 Home Chat / 事项 chat；群组另有 | bot 直接给 bot 发消息；群聊另有 | 以频道为主：`send_to_channel`、组长分派、`channel_reply` | 直接发（Orca / Rakazo），群组以后 |
| 类型 | handoff / question / status | request / result / question / status / fyi | assign / transfer / reply / result | question / handoff / status + reply |
| 找谁 | 名字 | 「别的 bot 怎么看它」一行 | 频道成员 + 组长路由 | `card` 一行 |
| 防循环 | 链路与权限（未细看） | 100 跳；回给发件方不算 | 每个请求 8 次自动分派、2 次 reply；reply 轮只答 | 4 跳、回执不算、答复轮只答 |
| 身份 | 来自哪个 bot | 「Message from X」；bot 发起的运行权限更低 | 「Request from teammate X」，不当用户的话 | 抬头注明不是用户；bot 发起的轮次降权 |
| 界面 | 对话里的卡 | 「Messaged / Message from」，点开只读 | 频道里可见 | 卡 + 只读往来 |


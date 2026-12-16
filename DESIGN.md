---
name: komo
description: 树荫下的账本：中性的墨与纸记账，陶土橙只标出此刻在场与正在运行的东西。
colors:
  ground: "#f4f4f4"
  surface: "#fcfcfc"
  raised: "#f0f0f0"
  active: "#e9e9e9"
  hover: "#ececec"
  hover-on-white: "#f3f3f3"
  border: "#e5e5e5"
  rule: "#eeeeee"
  control: "#d4d4d8"
  text: "#1a1a1a"
  muted: "#5c5c61"
  faint: "#6b6b70"
  primary: "#1a1a1a"
  primary-hover: "#36363a"
  accent: "#b95736"
  accent-pale: "#f6e4dc"
  negative: "#b3261e"
  negative-pale: "#fdf1f0"
  negative-ring: "#f1c9c5"
  pill-bg: "#f0f0f1"
  pill-ink: "#3f3f43"
  pill-wait-bg: "#fbf3d6"
  pill-wait-ink: "#6b4f0a"
  pill-bad-bg: "#fdecea"
  pill-bad-ink: "#8a1c15"
  wait-dot: "#c98a12"
  memory-off: "#a1a1a6"
  focus: "hsl(212 100% 48%)"
typography:
  page-title:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "24px"
    fontWeight: 600
    lineHeight: "32px"
    letterSpacing: "-0.01em"
  dialog-title:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "18px"
    fontWeight: 600
    lineHeight: "26px"
  section-title:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "16px"
    fontWeight: 600
    lineHeight: "24px"
  read:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: "26px"
  body:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "20px"
  label:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "13px"
    fontWeight: 500
    lineHeight: "20px"
  small:
    fontFamily: "Noto Sans, Noto Sans SC, PingFang SC, system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: "18px"
  mono:
    fontFamily: "Geist Mono, Noto Sans Mono, ui-monospace, monospace"
    fontSize: "0.93em"
    fontWeight: 400
rounded:
  xs: "4px"
  sm: "6px"
  control: "8px"
  inner: "10px"
  card: "12px"
  dialog: "16px"
  pill: "999px"
spacing:
  "1": "4px"
  "2": "8px"
  "3": "12px"
  "4": "16px"
  "5": "20px"
  "6": "24px"
  "7": "28px"
  "8": "32px"
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.surface}"
    typography: "{typography.label}"
    rounded: "{rounded.pill}"
    padding: "0 16px"
    height: "36px"
  button-primary-hover:
    backgroundColor: "{colors.primary-hover}"
  button-secondary:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text}"
    rounded: "{rounded.pill}"
    padding: "0 16px"
    height: "36px"
  button-secondary-hover:
    backgroundColor: "{colors.hover-on-white}"
  button-send:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.surface}"
    rounded: "{rounded.pill}"
    size: "32px"
  input:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    padding: "8px 10px"
    height: "36px"
  composer:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text}"
    typography: "{typography.read}"
    rounded: "{rounded.dialog}"
    padding: "6px"
  card:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.card}"
    padding: "16px"
  pill:
    backgroundColor: "{colors.pill-bg}"
    textColor: "{colors.pill-ink}"
    typography: "{typography.small}"
    rounded: "{rounded.pill}"
    padding: "0 7px"
    height: "20px"
  pill-wait:
    backgroundColor: "{colors.pill-wait-bg}"
    textColor: "{colors.pill-wait-ink}"
  nav-item:
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    padding: "0 8px"
    height: "34px"
  nav-item-hover:
    backgroundColor: "{colors.hover}"
  nav-item-active:
    backgroundColor: "{colors.active}"
  tab-selected:
    backgroundColor: "{colors.active}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    height: "30px"
  switch-on:
    backgroundColor: "{colors.primary}"
    rounded: "{rounded.card}"
    width: "40px"
    height: "24px"
  switch-off:
    backgroundColor: "{colors.control}"
  bubble-user:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.text}"
    typography: "{typography.read}"
    rounded: "{rounded.dialog}"
    padding: "8px 14px"
---

# Design System: komo

产品事实见 [PRODUCT.md](PRODUCT.md)；本文只记录**已经建成**的东西，不写打算做的事。界面与交互的规格在 [docs/web.md](docs/web.md)，以后的客户端方案在 [docs/clients.md](docs/clients.md)。token 的实现在 [apps/client/src/styles.css](apps/client/src/styles.css) 的 `@theme`，本文头部的 YAML 与它一一对应。

## Overview

**Creative North Star: "树荫下的账本"**

komo 的世界叫 **komorebi（木漏れ日）**：树叶间漏下的阳光。界面是一本放在树荫下的账本，墨与纸，记得清楚、经得起核对。光只从叶缝里漏下几处，**陶土橙（漏下的那点阳光）永远表示"此刻在场"或"正在运行"**，比如这一轮带上的记忆、上下文的占用、在跑的任务。光不是装饰，它的位置本身就是信息。小片刻攒成恒久之物，正是记忆随时间积累。

布局照 Claude 桌面版：左边带文字的侧栏，中间是对话，右栏可以折叠。密度是工作台级别的，字号 12–15，行高宽松，没有大标题区，也没有营销式留白。人格是"树荫下安静的朋友"：不惊扰，动效只做反馈，状态写实，数字不粉饰。

**动效人格。** 曲线统一用 `--ease: cubic-bezier(0.16, 1, 0.3, 1)`（指数缓出，没有回弹）。控件反馈 120ms（`--t`），抽屉 220ms，弹窗淡入 180ms。只有折叠、抽屉、弹窗出现和转圈这几种动效，没有入场动画；`prefers-reduced-motion` 下全部关掉。流式回复的光标是一个陶土橙竖条，1s 呼吸一次。

**Key Characteristics:**
- 无彩的墨与纸（纯中性灰，不偏绿也不偏黄），只用一种色相：陶土橙。
- 边线画在阴影层，1px 零模糊的环，不用 `border`。
- 机器的名字（变量名、模型 id、路径）用等宽字，和中文正文一眼分开。
- 光点按记忆离 prompt 的远近编码，从实心到空心到灰。
- 一份浅色主题，没有暗色。

## Colors

照 Claude 桌面端的简约配色（2026-11-03 起，原先偏绿的鼠尾草灰久看发怪）：白纸主区、浅中性灰侧栏、近黑正文，外加一种陶土橙。

### Primary
- **墨** (`#1a1a1a`, `--primary`)：唯一的实心按钮底色，用在发送、主操作、开关打开。悬停时变成 `#36363a`。
- **陶土橙** (`#b95736`, `--accent`)：唯一的色相，只落在"在场"与"运行中"上，见下面的叶隙光规则。比 Claude 的 `#c6613f` 深一档，好让"运行中"这类文字对白底过 4.5:1。淡橙 (`#f6e4dc`, `--accent-pale`) 只用作转圈的轨道。

### Neutral
（2026-12-09 照 Grok 改版：整体换成更浅、无彩的中性灰，主区是浮在灰底上的近白卡片。）
- **浅灰纸** (`#f4f4f4`, `--ground`)：外框底色（侧栏与主区卡片四周）、窄屏的 bot 列表、编辑中的 provider 与环境变量表单。一级离白，无彩。
- **近白纸** (`#fcfcfc`, `--surface`)：主区卡片、对话、右栏、弹窗。输入框外壳用纯白，比主区再亮半档。
- **浅纸** (`#f0f0f0`, `--raised`)：用户气泡、代码块、键值井、行内 `code`、空状态块、输入框的加号圆钮、标签页的槽。
- **按下** (`#e9e9e9`, `--active`)：当前项（bot、导航、标签、选中的行）、上下文条的空轨。
- **悬停** (`#ececec`, `--hover`)：用在纸色底上；白底上用 `#f3f3f3`（`--hover-on-white`）。
- **线** (`#e5e5e5`, `--border`) 与 **细线** (`#eeeeee`, `--rule`)：前者是区块分界与主区卡片的 1px 描边、胶囊的描边，后者是列表行之间。
- **控件灰** (`#d4d4d8`, `--control`)：关着的开关、虚线框、树状连线、"不再带"的光点。
- **正文** (`#1a1a1a`, `--text`)；**次要** (`#5c5c61`, `--muted`)；**更淡** (`#6b6b70`, `--faint`)。三档都对白底与纸色底过 4.5:1。

### 状态色
- **失败** (`#b3261e`, `--negative`)：错误文字、危险按钮的描边、待处理计数的底。危险悬停底 `#fdf1f0`（`--negative-pale`），危险框的环 `#f1c9c5`（`--negative-ring`），出错药丸是 `#fdecea` 底配 `#8a1c15` 字（`--pill-bad-*`）。
- **在等**：琥珀浅底 `#fbf3d6` 配深琥珀字 `#6b4f0a`（`--pill-wait-*`）；琥珀点 `#c98a12`（`--wait-dot`）表示缺凭证、要登录、在重试。
- **焦点蓝** (`hsl(212 100% 48%)`, `--focus`)：只给键盘焦点用。

### Named Rules
**叶隙光规则。** 陶土橙只表示"在场"和"运行中"。头像、链接、选中态、完成反馈、开关打开都不用陶土橙；唯一的例外是侧栏顶上的 komo 标记。开关是"选择"，不是"在场"，所以打开时是墨色；回复里的链接是墨色字配 `--faint` 下划线，悬停时下划线变实。

**一种色相规则。** 状态底色都是浅底配深字成对出现。上下文构成的分段条只用同一色相的三档陶土橙加几级灰，不引入第二种色相。

## Typography

**正文字体：** Noto Sans + Noto Sans SC（回退 PingFang SC、system-ui）
**等宽字体：** Geist Mono（回退 Noto Sans Mono、ui-monospace；只载了 400 / 500）

**性格：** 一套无衬线把中英文压在同一条基线上。中文不收紧字距，中英文之间由 `text-autospace` 自动留空。

### Hierarchy
- **页标题**（600，24/32，-0.01em）：记忆、事项、定时、待处理页的 h1。
- **弹窗标题**（600，18/26）：保留给以后的弹窗；设置弹窗 2026-11-03 起改用节标题这一档。
- **节标题**（600，16/24）：图表标题、列表头、详情标题、窄屏右栏标题、设置弹窗的顶栏标题与各节标题。
- **阅读**（400，15/26）：komo 的回复正文；用户气泡是 15/24，输入框是 15/20。阅读列宽上限 720px。
- **正文**（400，14/20）：界面默认字号。
- **标签**（13/20）：次要控件、表格数值、提示；可点的用 500。
- **小字**（400，12/18）：时间、计数、第二行说明。

### Named Rules
**三档字重规则。** 只用三档字重：400 用来读，500 表示可点，600 用于标题。`strong` 也压到 600。

**机器名字规则。** 环境变量名、模型 id、端点、路径、句柄、配置键都用 Geist Mono（`.mono`，0.93em）。等宽字体用作标题时只用 500，不让浏览器合成假粗体。

**等宽数位规则。** 数字一律用等宽数位（`.num`，`tabular-nums`），列里的数右对齐。

## Layout

- **外框**（1440 宽，2026-12-10 起按 docs/redesign-product.md 第一期）：`--ground` 底上左边 260 宽的侧栏，右边是主区卡片（`--surface`，20 圆角，1px `--border` 描边，距上、右、下各 8）。侧栏从上到下：komo 标志、胶囊搜索框（⌘K）、「对话」小标题（带加号）与 bot / 对话树，最底下只有定时与设置（目标不再有侧栏入口，从 bot 面板「在做的事 · 全部」进）。标志那一行右边是收起按钮，收起后主区卡片铺满（左边距也是 8），展开按钮落在卡片左上角、与顶栏同一行，顶栏和页头往右让开（记在本机 `komo.sidebar.collapsed`）。只有一个 bot 时树是平铺的：主对话一行（头像、名字、时间、最后一句、状态点），下面是它派出去的 worker；多个 bot 时每个 bot 一行，点小箭头展开；bot 行本身就是主对话（2026-12-16），点名字或摘要进主对话、在主对话时高亮，展开层里没有单独的「主对话」行，主对话派出的 worker 直接平铺在最上面。主区里对话是 `1fr`（阅读列 720 居中）加右栏（bot 面板 / 过程面板，默认 380，可拖；bot 面板默认收起）。
- **页面**（记忆、事项、定时、待处理）：内边距 28 / 32，主体是列表 `1fr` 加详情 360，间距 24。详情在宽屏贴顶常驻；没有选中时，定时与待处理页由列表独占。
- **设置弹窗**（2026-11-03 起照 Claude 桌面设置页）：固定 960 × 680，顶上 56 高的顶栏放"设置"（16/600）和关闭按钮，下面一条 `--border` 线；左栏 216 与右栏同一张白纸，中间一条 `--border` 竖线；右栏只在内部滚动。节标题（16/600）吸顶，换节时外框不动。
- **断点**：
  - ≤1180：右栏变右侧抽屉，默认收起，带遮罩；页面详情推成一层，左上角有返回。
  - ≤900：单栏。侧栏换成底部标签栏（对话、定时、设置三个），「对话」是铺满一屏的 bot / 对话树（就是侧栏，不列底部那两项）；bot 面板盖满整屏；主区不再是卡片，直接铺满。
  - ≤600：手机。左右边距 16；设置弹窗铺满，分节变成顶上横滑的药丸；表格行变两行；触屏上的图标按钮放大到 44。
- **节奏**：以 4 为步长，常用 4 / 8 / 12 / 16 / 20 / 24 / 28 / 32。卡片间距 12，列表行高 34（侧栏）或 12 的上下内边距（表格行）。

## Elevation & Depth

深度靠阴影层表达，分三级。纸色与白色两层底本身就构成第一层分层：侧栏是纸，工作区是白纸。

### Shadow Vocabulary
- **环** (`--ring: 0 0 0 1px rgb(0 0 0 / 0.12)`)：卡片、标签、预设卡、键值对的边线。
- **控件环** (`--ring-control: 0 0 0 1px rgb(0 0 0 / 0.2)`)：按钮、输入框、下拉框，比卡片深一级。
- **墨环** (`--ring-strong: 0 0 0 1px var(--text)`)：输入框聚焦、预设被选中。
- **轻抬** (`--lift: var(--ring), 0 2px 2px rgb(0 0 0 / 0.04)`)：所有卡片。
- **浮起**：输入框是 `0 2px 8px / 0.05`；菜单是 `0 8px 24px / 0.12`；设置与 ⌘K 弹窗是 `0 24px 48–64px rgb(0 0 0 / 0.18)`。
- **遮罩**：抽屉用 `rgb(0 0 0 / 0.28)`，弹窗 `::backdrop` 用 0.32。

### Named Rules
**阴影描边规则。** 卡片、输入框、按钮、标签都不用 `border`，而是画 1px 零模糊的环。环的透明度随底色走，放在纸色侧栏上也不会发灰。列表行之间的分隔线和虚线框（空状态、添加卡）仍然用 `border`。

**真浮起规则。** 只有真正浮在别的东西之上的元素才有远处的柔影，也就是输入框、菜单和弹窗。

## Shapes

- 圆角分档：
  - 控件 8：按钮、输入框、导航行、标签页；
  - 卡片 12：卡片、菜单、表格容器；
  - 弹窗 16：设置、⌘K、展开的唤醒全文；
  - 主区卡片 20、用户气泡 22、输入框外壳 28（照 Grok 的大圆角）；
  - 内层 10：预设卡、目录行、⌘K 结果行；
  - 小件 4 / 6：行内 code、`…` 按钮、小标签；
  - 胶囊 999：按钮、图标按钮、搜索框、标签页、唤醒小卡、空会话的起手、状态药丸、模型筹码。
- 圆形：发送按钮、头像、光点、状态点。
- 方形 2px 圆角：领域标记、上下文图例色块。
- 树状连线：子会话前是一根 1px 的 `--control` 折线，左下角 4px 圆角。
- 虚线框：只剩"添加"卡用 1px dashed `--control`；空状态与加载失败改成 `--raised` 底、14 圆角的灰块（2026-12-09）。

## Components

### Buttons
- **形状**（2026-12-09 起照 Grok）：胶囊（999 圆角），高 36（小号 28），左右内边距 16（小号 12）。
- **主按钮**：墨底白字，没有环；悬停变 `#36363a`。一屏最多一个，最常见的就是发送。
- **普通按钮**：白底配控件环，字重 500；悬停用 `--hover-on-white`，按下时缩放到 0.97。
- **危险按钮**：用 `--negative` 描边配红字，悬停变 `#fdf1f0` 底。
- **图标按钮**：32 见方的圆，没有底，`--muted` 色；悬停出灰底并变成正文色。开着的状态（如右栏开关）用 `--active` 底。
- **文字按钮**：正文色、500，带下划线（偏移 3px）。安静版是 400、`--muted`，悬停时才出下划线。

### Inputs / Fields
- **样式**：白底配控件环，8 圆角，高 36，内边距 8 / 10；占位字用 `--faint`。
- **聚焦**：环变成墨色（`--ring-strong`），不画外发光。键盘焦点另有 2px `--focus` 描边，偏移 2px。
- **开关**：40 × 24，关着是控件灰，开着是墨色，白色圆钮 160ms 滑动。
- **分段切换**：放在 `--hover` 灰槽里，选中段是白底加环。
- **键值对**：左列是浮起的浅灰底标签，右列是无环输入框，整组外面一圈环，圆角 10。

### Composer
两态（2026-12-15）：窄屏没聚焦、没内容时是一行 28 圆角胶囊——左边加号（`--raised` 圆钮，只管附件）、居中的占位「问点什么 / Ask anything」、右边发送；聚焦或有内容（桌面一直）长成 24 圆角的两行卡片：上面多行文字（随内容长高，到上限框里滚），下面工具行：加号、模型胶囊（原来在对话顶栏）、上下文圆环、发送（在跑时是停止）。两态共用同一组元素，切换用 180ms 指数缓出的高度过渡。纯白底，1px 淡边加一层很轻的柔影，聚焦时环变深。上下文：桌面在圆环旁写全「上下文 14%（142k / 1.0M）· 本轮已花」；窄屏只留 16px 圆环，点开小菜单（悬停 title）看同一句，到 80% 圈和字变成提醒色（`--wait-dot` / `--pill-wait-ink`），胶囊态也露出圆环。不放麦克风（系统键盘有听写）。不能发送时底变 `--raised`，发送按钮降到 35% 透明。软键盘弹起时输入框贴着键盘，底部不再留安全区。

### Cards / Containers
- **圆角** 12，**白底**，**轻抬**（`--lift`），没有 `border`。
- **会话顶栏**（2026-12-10，2026-12-15 改实底）：56 高，浮在正文上（绝对定位，不占高度），`--surface` 实底，正文滚到它下面后底边出一条 1px `--border` 线（原来的渐隐让手机上滚过的字透出来、压住半行）。主对话的胶囊只有 bot 名，别的对话是「bot / 对话名」。模型胶囊挪进输入框工具行。一行从左到右：窄屏的返回键、bot 名胶囊（`--raised` 底，bot 名、状态点、「/ 对话名」）、模型胶囊（主对话显示 bot 的模型与推理强度，点开 bot 面板设置；支线对话是下拉，选模型与推理强度）；右边是等待中、bot 面板按钮（有事要你时右上角一个琥珀点）。
- **右栏分段**（2026-11-03 起不再是卡片，照新版 Claude 桌面端）：左边一条 `--border` 细线；每段 28 高的可折叠小标题（13，`--muted`，悬停变正文色），右边是数值；行 32 高、图标 16、一行截断、行尾 12 的淡字，悬停铺 `--hover-on-white`；段与段之间一条 `--border`。
- **设置行**（2026-11-03 起不再是卡片，照 Claude 桌面设置页）：一项一行，左边是名字（15/400）加一句 `--muted` 说明，右边是控件，行间一条 `--rule` 细线，不画环也不抬；手机上控件换到说明下一行（开关除外）。模型提供商、环境变量、MCP 列表同样是细线分行，键值（Gateway、记忆索引）是左 `--muted` 键、右值的行。只有展开编辑的表单落在 `--ground` 的井里。
- **bot 面板「用量」标签**（2026-12，二期）：上面照旧是这段对话的上下文与花费两行；下面「近 7 天」一节，数全来自 `GET /v1/usage`。合计是键值行（左 `--muted` 名字、右 `num` 数、行间 `--rule`）：请求、输入、缓存读、命中率、缓存写、输出、推理。provider 没报的项写「未知」，不写 0；只报了一部分请求时写「数（N/M 次报了）」，命中率只按报了的请求算。「每天」一行一天：`--muted` 的 `MM-DD`、6 高的圆头横条（`--hover` 底、`--muted` 填，按这 7 天最多的一天归一）、输入数、`--muted` 命中率，没请求的天写「—」不写 0%。「最耗的」是可点的行：`--muted` 小字种类（主对话 / 对话 / worker / 定时）、标题截断、行尾淡字「输入 · 命中率」。最底下一行 `--faint` 脚注写按哪个时区算天。不用颜色表示好坏，不用陶土橙。
- **你的时区**（设置弹窗「通用」，2026-12，二期）：一个设置行，名字「你的时区」，说明写它管什么（主动看看的时刻、整理的「今天」、新建定时不给时区时）；没设时说明里写「跟着系统时区（X）」。控件是等宽字的文本框（带 IANA 名补全），旁边「保存」，设过时多一个「跟随系统」。界面上凡是按天、按时刻算的（用量的天、主动看看的时刻）都按这个时区显示，并在旁边或脚注里写明时区，不默默用浏览器时区。
- **键值井**：`--raised` 底，8 圆角，用来展示来历、元信息这类只读键值（待处理、轨迹的详情）。
- **键值行**：事项、记忆、定时的详情不用井，照 Claude 桌面设置页一行一项：左边 `--muted` 标签，右边值右对齐，行间 `--rule` 细线。这三页的列表也一样：节标题（16/600）下一行一项，行间只有细线，列名是并进节标题行的灰色小字，不画表头线。

### Navigation
- **侧栏行**：高 36 的胶囊（999 圆角），落在 `--ground` 上。悬停是 `--hover`；当前项是 `--active` 加 500 字重。图标用 16px 线描，颜色 `--muted`；bot 行前面是状态点（空闲灰点、运行中陶土橙呼吸点、在等你琥珀空心圈）。
- **会话行**：只显示标题。行尾的 `…` 在悬停、键盘聚焦或菜单打开时才出现，触屏上一直显示；菜单里的删除需要二次确认。worker 挂在派它的对话下面缩进，前面一条细线（见下「对话与 worker」）。
- **对话树**（2026-12-10）：主对话行 44 高，前面 32 的 bot 头像（名字首字灰底圆，有图用图），第二行是最后一句（`--muted`，一行截断）；worker 行只有状态点、标题、时间。主动看看、watchdog 与其他没有用户消息的定时会话不进树；默认列 6 条，多的点「展开」。主对话下面依次是「新对话」（加号 + 文字，`--muted`）、这个 bot 的支线对话（对话图标带状态点、标题、时间；悬停时「⋯」盖住时间，右键同一个菜单：改名、归档），worker 挂在派它的对话下面，派它的不在列表里的 worker 单独一组，最底下是折起来的「已归档（n）」（`--faint`）。改名就地变成一个 32 高的输入框（`--surface` 底、`--border` 环）。
- **对话与 worker**（2026-12-10，照 Orca Bots 在 bot 下分列 chat 与 worker）：
  - **叫法**：「对话」是用户开、用户在里面说话的会话（主对话、支线对话）；「worker」是 bot 派出去干活的后台会话（`komo worker start`，会话 kind = `task`）。界面上对话不叫 thread / 会话 / 任务，worker 不叫任务 / 子会话。定时运行、主动看看这类看不见的后台会话归「运行记录」，不算 worker，不进侧栏。
  - **图标**：对话是 `chat`（对话气泡），worker 是 `worker`（扳手），都是 `components/icon.tsx` 里 1.5 描边的线描，16 框里画 14，`--muted`；画在 `features/sessions/worker.tsx` 的 `ChatMark` / `WorkerMark`，侧栏、worker 页顶栏、派出回执与交回卡、⌘K、bot 面板「在做的事」与用量「最耗的」、等待弹窗都用这两个，不用 emoji。
  - **状态点**：7px，叠在图标右下角，外圈 1.5px 是所在的底色。worker 运行中陶土橙呼吸点（陶土橙仍只表示在场 / 运行中）；在等你琥珀空心圈；没做完（停了、没完成）`--negative` 红点；交回或空闲 `--control` 中性灰点。对话只在运行中、在等你时有点，空闲不画。
  - **标题**：worker 显示标题本身，存量标题前的「任务·#短号」在界面上去掉（后端存的不改）；短号 `#xxxx` 是次要信息，等宽 `--faint` 小字：侧栏里放在第二行开头（后接「 · 最后一句」，去掉交回时末尾的「状态：…」），回执、交回卡、⌘K、面板里跟在标题后；窄屏的 worker 页顶栏只留 `#短号`。
  - **位置**：侧栏每个 bot 下面先列对话，worker 挂在派它的那段对话下面（缩进，左边一条 `--control` 细线对着对话图标的中线）；派它的不是这里列着的对话（别的 worker 派的、已归档的对话派的）就在对话之后单独一组，组头是 `--faint` 小字「worker」。只有一个 bot 时的平铺同样如此。worker 行第一行是标题与时间，第二行 `#短号 · 最后一句`（`--faint`，一行截断）。
  - **worker 页**：顶栏胶囊是「bot 名 / worker 图标 标题 worker · #短号」，胶囊右边一个安静的「← 派它的对话名」文字链接（窄屏收起，左上角返回键回那段对话）；不出开场白与起手胶囊。输入框照后端现有规则。
  - **派出回执与交回卡**：行首同一个 worker 图标与状态点，标题后 `#短号`，整行可点进 worker 页（「打开 worker」）。
  - **归档与删除**（2026-12-10，对话与 worker 同一套）：入口是侧栏行悬停的「⋯」与右键（同一个菜单），以及 worker 页和支线对话页顶栏右侧的「⋯」（手机上就是顶栏同一格）；主对话两个都没有。
    - **归档**：收进这个 bot 底下折起来的「已归档（n）」——对话与 worker 共用一组，先对话后 worker，worker 照样是扳手图标，整行 `--faint`、不画状态点；行菜单里是「取消归档」与「删除」。还在跑的不能直接归档：菜单项换成「停下并归档」，二次确认（说明会取消没跑完的这一轮与排着的消息）后先停再归档。
    - **删除**：二次确认，确定按钮用 danger 样式；在跑的先停下。删了的哪个列表都不再出现（侧栏、已归档、⌘K），内容不抹掉，命令行 `komo worker list --all` 看得到、`komo worker unarchive` 能拿回来；网页不给彻底清除。
    - 归档或删除的正是当前打开的这段：worker 回派它的对话，对话回 bot 主对话。已归档的页面能看不能说，输入框说明「取消归档后可以接着聊」。⌘K 只搜没归档的。
- **⌘K 搜索弹窗**：760 宽，距顶 12vh。顶上是 16px 的输入，下面一排类型标签（会话、事项、记忆、定时），中间是分组结果（行高 40，圆角 10，选中行用 `--active` 底并在行尾显示回车图标），底部是快捷键提示，手机上隐藏。
- **设置弹窗**：左栏是白纸上的一列分节（当前项 `--active`，悬停 `--hover-on-white`），待处理数用红色计数，在等的用琥珀计数。

### Conversation
- **用户消息**：靠右的灰气泡（`--raised`，22 圆角，内边距 16 / 10，最宽 80%），下面一行是时间和复制按钮。
- **唤醒与巡检提示**（`[唤醒 · …]`、`[后台任务 #…]`、`[监听 #…]` 与「主动看看」的内置提示）：不是用户写的话，不画成气泡；是一行描边胶囊小卡（首行文字 + 箭头，`--muted`），点开在下面的 `--raised` 块里看全文。
- **别的 bot 发来的消息**（提问、交给你、告知、答复）：不是气泡也不是胶囊小卡，是一张描边卡（`--surface` 底、`--border` 边、16 圆角）：头像、名字（半粗）、`off` 色的类型标签、右边淡色消息 id；下面一行 `--muted`「bot 发来的，不是你说的」，再下是正文。不用陶土橙。发件方那边只是一行 `--muted` 的「已问 X：…」。
- **空会话**（还没说过话，2026-12-10 起）：居中的 bot 头像、一句按 SOUL.md 生成的开场（24px，窄屏 20px，最宽 32em，`text-balance`），下面 2–3 条起手：描边胶囊（`--surface` 底、`--border` 环、`--muted` 字，悬停 `--hover` 与 `--text`），没有图标，不用陶土橙。点了只把那句话换进输入框，不自动发送。拿不到开场白时只有「有什么要我做的？」，没有胶囊。发出第一句话后回到输入框贴底的样子。
- **komo 的回复**：没有气泡，直接是 15/26 的正文。链接是墨色字配淡下划线；表格只用细横线。
- **一轮**：照 DeepSeek Harness 的 Chat。"已完成，用时 …"一行下面有一条细线，点它收起或展开这一轮的过程；回复始终可见，收起只收过程。相邻的思考与工具调用并成一组，组头是类别图标加活动摘要（"已搜索代码并读取文件"），悬停或展开时图标换成箭头；展开后每行"动作 · 详情"，默认 `--faint`、悬停变墨，行距 4，组头与内容 8，回复与过程行 12。调用再展开是 `--raised` 底的卡，命令在上可复制，输出在下是白底、横向滚动，卡下一个描边小药丸"查看"跳到轨迹。召回收成一行；插话带一个浅灰小标签。
- **轨迹**：标题旁"对话 / 轨迹"两个标签；改动是右上角一个图标按钮（方框里一个 ±），悬停出近黑底白字的提示（8 圆角，快捷键淡一档）。顶上一排工具（时长、轮次、调用）和搜索；时间概览是三条泳道（输入 / 模型 / 工具），墨色深浅区分，不另起色相，陶土橙只给正在跑的那格，拖选区间用一层极淡的墨色加两条细边。记录表一行一条：22px 的小方块图标（用户墨底白字，助手 `--active` 底，思考、系统、上下文描边），内容一行截断，右边四列数字；轮头吸顶。选中行左侧一条 2px 墨线。详情是浮起的白卡（`--lift`），标签页下划线式，窄屏从底部升起成 16 圆角的抽屉。
- **改动**：一轮末尾一张卡（`--ring`，12 圆角）：抬头 24px 描边小方块里一个图标、"N 个文件已更改"和合计，下面一行一个文件，目录 `--faint`、文件名墨色，增删数等宽小字；"新建 / 删除"是灰药丸。改动标签里一个文件一张卡，展开时抬头铺 `--raised`，下面是带新旧行号的 unified diff，hunk 头一行 `--raised` 底淡字。增删是全站陶土橙之外唯一另起色相的地方（2026-11-03，原先的单色看不出改了哪里）：加的行浅绿底、删的行浅红底，字仍是墨色；行号栏和 + / − 符号深一档（`--diff-*-gutter` / `--diff-*-ink`）；一段删行紧跟一段加行时两两配对，行内改了的那段再深一档（`--diff-*-hl`）；增删数 `+a` 绿、`−d` 红。新建的文件整段都是加的，正文不铺绿底，只留行号栏与符号的绿。
- **加载**：放平的灰条骨架，没有微光；出错和空状态都留在出问题的那一块里，一句话加一个动作。
- **后台工作投进来的话**（`docs/web.md` §21）：定时结果、建议卡、回执上面一行 `--muted` 的 label 来源小字（「主动看看 · 09:00」）加一个 `--faint` 的「看过程」；回执本身也是一行 label 小字，「详情 / 撤销」是安静的文字按钮，不画卡（「改了身份说明」同样一行，不因为是 SOUL 就加重）。建议卡是 `--raised` 底、`--ring` 的卡，里面每条建议照 bot 面板的样子。worker 交回卡同一套卡样。不加图标、不加入场动画；只有「在跑」用陶土橙。

### 光点与在场光阶（Signature）
光点表示记忆离模型的 prompt 有多近。直径 8，在列表里 7。

| 档 | 光点 |
|---|---|
| 每次都带（生效的约定） | 实心陶土橙 |
| 相关才带（生效的线索、未分类） | 1.5px 陶土橙空心圈 |
| 暂停 | 候选是 `--faint` 虚线圈，有争议是 `--negative` 细圈 |
| 不再带（遗忘、取代、归档） | 灰点（`--control`，图上用 `#a1a1a6`） |

光点出现在每一轮"完成，用时 …"那一行的右侧、展开后过程的第一行、右栏的"带上的记忆"，以及记忆页的"攒下的记忆"图。那张图的横轴是记下的日子，点的面积是带进对话的次数；上方的图例同时也是筛选。事项页每行右边用同一套点，表示为这件事记下的记忆。

### 状态点
- **事项、定时、待处理**：只用墨与灰。
  - 在做的目标：墨点
  - 领域：墨方块
  - 在等：琥珀圈
  - 搁置：虚线圈
  - 结案：灰点
  - 出错：红点
- **设置里的连接状态**（`kstate`）：
  - 能运行（已设置、已连上、在跑）：陶土橙小点
  - 缺凭证、要登录、在重试：琥珀点加琥珀字
  - 起不来：红点加红字
  - 已断开、没起：灰点

## Do's and Don'ts

### Do:
- **Do** 颜色只引用 `:root` 的语义 token。新增颜色先加 token，再写进本文头部。
- **Do** 用 1.5px 描边的内联 SVG 画图标（16px，`svg.i`）。
- **Do** 用产品自己的话写文案：界面用中文，术语与 `docs/komo_bot.md`、`docs/memory.md` 一致（约定、线索、目标、领域、对话、worker、插话）。
- **Do** 如实写数：没有的写"—"，零就写 0；估算的数在旁边说明口径。
- **Do** 键盘焦点一律画 `--focus` 蓝色 2px 描边。

### Don't:
- **Don't** 把陶土橙用在强调、选中态、完成反馈或开关上。
- **Don't** 引入第二种色相，也别让中性灰带上色偏。
- **Don't** 给卡片、输入框、按钮写 `border`。
- **Don't** 用 emoji 或 Unicode 字符充当图标。
- **Don't** 加入场动画、回弹曲线或骨架微光。
- **Don't** 给只是放在原地的东西加柔影。

v0.8 之前的前端（`apps/app` 共享渲染层、dusk 暗色主题、叶隙光斑材质 `.komorebi-dapple`、变动余光、五级记忆光阶）随 v0.8 脚手架删除（`ddaaabeb`），要参考请看 git 历史。

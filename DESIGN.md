---
name: komo
description: 跟随系统深浅，纯灰阶铺底，亮琥珀只标"等你"，陶土橙只标此刻在场与正在运行的东西。
# 浅色一份，深色（默认）一份，名字相同；和 styles.css 一一对应
colors:
  ground: "#f5f5f5"
  under: "#f5f5f5"
  surface: "#fdfdfd"
  card: "#ffffff"
  thumb: "#ffffff"
  raised: "#f0f0f0"
  active: "#e9e9e9"
  hover: "#ececec"
  hover-on-white: "#f3f3f3"
  border: "#e8e8e8"
  rule: "#efefef"
  control: "#d4d4d4"
  text: "#0a0a0a"
  muted: "#5c5c5c"
  faint: "#6e6e70"
  primary: "#0b0b0b"
  primary-hover: "#2e2e2e"
  on-primary: "#ffffff"
  bubble: "#0b0b0b"
  on-bubble: "#ffffff"
  float: "#ffffff"
  bot-bubble: "#f3f3f3"
  bubble-well: "#e7e7e7"
  accent: "#b95736"
  accent-pale: "#f6e4dc"
  negative: "#b3261e"
  negative-pale: "#fdf1f0"
  negative-ring: "#f1c9c5"
  diff-add-bg: "#eaf3e0"
  diff-add-gutter: "#d9e9c9"
  diff-add-hl: "#c4dca9"
  diff-add-ink: "#3d6b26"
  diff-del-bg: "#fcefed"
  diff-del-gutter: "#f7dcd8"
  diff-del-hl: "#f0c0b9"
  diff-del-ink: "#b3261e"
  pill-bg: "#f0f0f1"
  pill-ink: "#3f3f43"
  pill-wait-bg: "#fbf3d6"
  pill-wait-ink: "#6b4f0a"
  pill-bad-bg: "#fdecea"
  pill-bad-ink: "#8a1c15"
  wait-dot: "#eaa142"
  on-wait: "#201a08"
  focus: "hsl(212 100% 48%)"
  ring: "rgb(0 0 0 / 0.08)"
  ring-strong: "rgb(0 0 0 / 0.13)"
  memory-off: "#a1a1a6"
colors-dark:
  ground: "#1b1b1b"
  under: "#0e0e0e"
  surface: "#161616"
  card: "#222222"
  thumb: "#3d3d3d"
  raised: "#2a2a2a"
  active: "#333333"
  hover: "#2b2b2b"
  hover-on-white: "#2e2e2e"
  border: "#303030"
  rule: "#282828"
  control: "#4c4c4c"
  text: "#ffffff"
  muted: "#a9a9ab"
  faint: "#8e8e90"
  primary: "#ffffff"
  primary-hover: "#dedede"
  on-primary: "#0b0b0b"
  bubble: "#5c5c5c"
  on-bubble: "#ffffff"
  float: "#363636"
  bot-bubble: "#222222"
  bubble-well: "#303030"
  accent: "#f0825f"
  accent-pale: "#3b2720"
  negative: "#ff8f85"
  negative-pale: "#36211f"
  negative-ring: "#6e3a35"
  diff-add-bg: "#1b2a1a"
  diff-add-gutter: "#223522"
  diff-add-hl: "#35562f"
  diff-add-ink: "#9fd08a"
  diff-del-bg: "#2f1d1c"
  diff-del-gutter: "#3c2422"
  diff-del-hl: "#66332f"
  diff-del-ink: "#ff9d94"
  pill-bg: "#2e2e2e"
  pill-ink: "#d4d4d4"
  pill-wait-bg: "#3a301a"
  pill-wait-ink: "#f5cf6b"
  pill-bad-bg: "#3a2321"
  pill-bad-ink: "#ffa79f"
  wait-dot: "#f5cf6b"
  on-wait: "#201a08"
  focus: "hsl(212 100% 65%)"
  ring: "rgb(255 255 255 / 0.07)"
  ring-strong: "rgb(255 255 255 / 0.13)"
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
    fontFamily: "Noto Sans Mono, ui-monospace, monospace"
    fontSize: "0.93em"
    fontWeight: 400
rounded:
  xs: "4px"
  sm: "6px"
  control: "8px"
  inner: "10px"
  card: "16px"
  dialog: "20px"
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
    textColor: "{colors.on-primary}"
    typography: "{typography.label}"
    rounded: "{rounded.pill}"
    padding: "0 16px"
    height: "36px"
  button-primary-hover:
    backgroundColor: "{colors.primary-hover}"
  button-secondary:
    backgroundColor: "{colors.card}"
    textColor: "{colors.text}"
    rounded: "{rounded.pill}"
    padding: "0 16px"
    height: "36px"
  button-secondary-hover:
    backgroundColor: "{colors.hover-on-white}"
  button-send:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.pill}"
    size: "32px"
  input:
    backgroundColor: "{colors.card}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    padding: "8px 10px"
    height: "36px"
  composer:
    backgroundColor: "{colors.card}"
    textColor: "{colors.text}"
    typography: "{typography.read}"
    rounded: "{rounded.dialog}"
    padding: "6px"
  card:
    backgroundColor: "{colors.card}"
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
    backgroundColor: "{colors.bubble}"
    textColor: "{colors.on-bubble}"
    typography: "{typography.read}"
    rounded: "{rounded.dialog}"
    padding: "8px 14px"
---

# Design System: komo

产品事实见 [PRODUCT.md](PRODUCT.md)；本文只记录**已经建成**的东西，不写打算做的事。界面与交互的规格在 [docs/web.md](docs/web.md)，以后的客户端方案在 [docs/clients.md](docs/clients.md)。token 的实现在 [apps/client/src/styles.css](apps/client/src/styles.css) 的 `@theme`，本文头部的 YAML 与它一一对应。

## Overview

**2026-12-26 起默认深色，布局照 Grok Bot**：左栏只有 bot，右边是和选中 bot 的一段长期对话，点名字才出现资料页。没有收件箱、事项这样的入口，要你处理的都在对应 bot 的对话里。设置 › 通用 › 外观可换浅色或跟随系统，只存在本机。

**Creative North Star: "树荫下的账本"**

komo 的世界叫 **komorebi（木漏れ日）**：树叶间漏下的阳光。界面是一本放在树荫下的账本，墨与纸，记得清楚、经得起核对。光只从叶缝里漏下几处，**陶土橙（漏下的那点阳光）永远表示"此刻在场"或"正在运行"**，比如这一轮带上的记忆、上下文的占用、在跑的任务。光不是装饰，它的位置本身就是信息。小片刻攒成恒久之物，正是记忆随时间积累。

布局：左边是大头像的侧栏，中间是对话，右栏可以折叠。密度是工作台级别的，字号 12–15，行高宽松，没有大标题区，也没有营销式留白。人格是"树荫下安静的朋友"：不惊扰，动效只做反馈，状态写实，数字不粉饰。

**动效人格。** 曲线统一用 `--ease: cubic-bezier(0.16, 1, 0.3, 1)`（指数缓出，没有回弹）。控件反馈 120ms（`--t`），抽屉 220ms，弹窗淡入 180ms。只有折叠、抽屉、弹窗出现和转圈这几种动效，没有入场动画；`prefers-reduced-motion` 下全部关掉。流式回复的光标是一个陶土橙竖条，1s 呼吸一次。

**Key Characteristics:**
- 底、字、线都是无彩的灰阶。带颜色的只有三样：bot 的脸、陶土橙（在场与运行）、亮琥珀（等你）。
- 边线画在阴影层，1px 零模糊的环，不用 `border`。
- 机器的名字（变量名、模型 id、路径）用等宽字，和中文正文一眼分开。
- 光点按记忆离 prompt 的远近编码，从实心到空心到灰。
- 默认跟随系统，深浅两份都要好看；两份 token 同名，组件不写死颜色。

## Colors

深色的值在头部 `colors-dark` 与 `styles.css` 的 `:root:not([data-theme="light"])`：近黑主区（`#161616`）、亮一档的侧栏（`#1b1b1b`）、再亮一档的卡片（`#222222`）、白字（`#ffffff`），灰阶都不带色相。下面各条写的十六进制是浅色的值，用途两份相同。

三层底：`--ground`（侧栏）、`--surface`（主区）、`--card`（浮在上面的一块：卡片、按钮、菜单、弹窗、输入框）。浅色里 `card` 与 `surface` 同是白，靠描边分；深色里靠亮一档分。实心按钮上的字用 `--on-primary`，不写白。

### Primary
- **墨** (`#0b0b0b`, `--primary`)：唯一的实心按钮底色，用在发送、主操作、开关打开。悬停时变成 `#2e2e2e`。
- **陶土橙** (`#b95736`, `--accent`)：唯一的色相，只落在"在场"与"运行中"上，见下面的叶隙光规则。比 Claude 的 `#c6613f` 深一档，好让"运行中"这类文字对白底过 4.5:1。淡橙 (`#f6e4dc`, `--accent-pale`) 只用作转圈的轨道。

### Neutral
（2026-12 参考 Claude Duet 极简改版：整体采用无彩浅中性灰侧栏 + 1px 细线 + 全幅白底主区。）
- **浅灰纸** (`#f5f5f5`, `--ground`)：侧栏底色、编辑中的 provider 与环境变量表单。一级离白，无彩。
- **垫底** (`#f5f5f5`，深色 `#0e0e0e`，`--under`)：窄屏垫在对话下面的 bot 列表，深色里比主区再暗一档。
- **白纸** (`#fdfdfd`, `--surface`)：全幅主区、对话、右栏、弹窗、独立白底动作卡。
- **用户气泡**（`user-bubble` 工具类）：底色就是当前 bot 那张脸的颜色，不压深，深浅两套外观同色；字是白色（对比度约 2.3–3，是有意的取舍）。只有很浅的米白（`#f3ecdd`）用深色字 `#19191b`，并带一圈 1px 的 `#d8cdb4` 细边。取值在 `features/bots/face.ts`。头像是图片、或认不出是哪个 bot 时用 `--bubble` / `--on-bubble`（`#0b0b0b`，深色 `#5c5c5c`，配白字）。
- **bot 气泡** (`#f3f3f3`，深色 `#222222`，`--bot-bubble`，用 `bot-bubble` 工具类)：没有描边。提问、建议、派出的任务也用它。里面的代码块和字母格用 `--bubble-well`（`#e7e7e7` / `#303030`）。
- **浮层按钮** (`#ffffff`，深色 `#363636`，`--float`)：对话顶上的圆按钮、名字胶囊、资料页按钮、输入框，配 `--shadow-ring-control`。
- **浅纸** (`#f0f0f0`, `--raised`)：代码块、键值井、行内 `code`、空状态块、输入框的加号圆钮、标签页的槽。
- **按下** (`#e9e9e9`, `--active`)：当前项（bot、导航、标签、选中的行）、上下文条的空轨。
- **悬停** (`#ececec`, `--hover`)：用在纸色底上；白底上用 `#f3f3f3`（`--hover-on-white`）。
- **线** (`#e8e8e8`, `--border`) 与 **细线** (`#efefef`, `--rule`)：前者是区块分界、胶囊描边与顶栏滚动底线，后者是侧栏与主区分界线及列表行分隔。
- **控件灰** (`#d4d4d4`, `--control`)：关着的开关、虚线框、树状连线、"不再带"的光点。
- **正文** (`#0a0a0a`, `--text`)；**次要** (`#5c5c5c`, `--muted`)；**更淡** (`#6e6e70`, `--faint`)。三档都对白底与纸色底过 4.5:1。

### 状态色
- **失败** (`#b3261e`, `--negative`)：错误文字、危险按钮的描边、待处理计数的底。危险悬停底 `#fdf1f0`（`--negative-pale`），危险框的环 `#f1c9c5`（`--negative-ring`），出错药丸是 `#fdecea` 底配 `#8a1c15` 字（`--pill-bad-*`）。
- **在等**：琥珀浅底 `#fbf3d6` 配深琥珀字 `#6b4f0a`（`--pill-wait-*`）；琥珀点 `#eaa142`（`--wait-dot`）表示缺凭证、要登录、在重试、记忆服务没接上。一组「等你处理」的卡片外面不再铺底色或描琥珀框，只在标题前放一个 8px 琥珀点。
- **焦点蓝** (`hsl(212 100% 48%)`, `--focus`)：只给键盘焦点用。

### Named Rules
**叶隙光规则。** 陶土橙只表示"在场"和"运行中"。链接、选中态、完成反馈、开关打开都不用陶土橙；唯一的例外是 Main Bot 的脸。开关是"选择"，不是"在场"，所以打开时是墨色；回复里的链接是墨色字配 `--faint` 下划线，悬停时下划线变实。

**只有「等你」发亮。** 深色里 `--wait-dot`（`#f5cf6b`）只用在要用户处理的东西上：头像角上的点、名字胶囊里的点。文字不上色：「等你处理」「运行中」这类词都是灰，颜色只留在点上，出错才用红字。计数、完成、普通提醒都用灰。

**一种色相规则。** 状态底色都是浅底配深字成对出现。上下文构成的分段条只用同一色相的三档陶土橙加几级灰，不引入第二种色相。

## Typography

**正文字体：** Noto Sans + Noto Sans SC（回退 PingFang SC、system-ui）
**等宽字体：** Noto Sans Mono（回退 ui-monospace、系统等宽）。正文与等宽都不打包字体文件，本机没装就用回退

**性格：** 一套无衬线把中英文压在同一条基线上。中文不收紧字距，中英文之间由 `text-autospace` 自动留空。

### Hierarchy
- **页标题**（600，24/32，-0.01em）：应用详情的名字。
- **弹窗标题**（600，18/26）：保留给以后的弹窗；设置弹窗的各类标题用页标题这一档。
- **节标题**（600，16/24）：图表标题、列表头、详情标题、窄屏右栏标题。
- **阅读**（400，15/26）：komo 的回复正文；用户气泡是 15/24，输入框是 15/20。阅读列宽上限 720px。
- **正文**（400，14/20）：界面默认字号。
- **标签**（13/20）：次要控件、表格数值、提示；可点的用 500。
- **小字**（400，12/18）：时间、计数、第二行说明。

### Named Rules
**三档字重规则。** 只用三档字重：400 用来读，500 表示可点，600 用于标题。`strong` 也压到 600。

**机器名字规则。** 环境变量名、模型 id、端点、路径、句柄、配置键都用等宽字体（`.mono`，0.93em）。等宽字体用作标题时只用 500，不让浏览器合成假粗体。

**等宽数位规则。** 数字一律用等宽数位（`.num`，`tabular-nums`），列里的数右对齐。

## Layout

- **外框**：左边 288 宽的 `--ground` 侧栏，右边铺满的 `--surface` 主区。侧栏顶上一行靠右三个按钮：收起、搜索、新建 bot（后两个是 40 的圆底）。下面居中的小卡是置顶的 bot，默认只有默认 bot 一张（64 的头像加名字，两张以上时头像 56、一行最多三张，没起过名字的叫 Komo Bot；默认 bot 的头像右下角压一枚圆章，直径是头像的 30%、最小 10px，墨色实心圆里一颗反白的星，周围从头像上挖空一圈；悬停时右边浮出 260 宽的小卡，写名字和最后一句话，最多两行），再往下其他 bot 一个一行（头像、名字、最后一句话或状态）。最底下一行是设置（圆底图标）和「连接应用」胶囊。收起后是只剩头像和图标的窄栏，记在本机 `komo.sidebar.collapsed`。任务、对话、定时都在 bot 资料页里。对话是阅读列（720 居中）加右栏（bot 资料页 / 过程面板，默认收起，可拖）。
- **页面**（记忆、定时）：内边距 28 / 32，主体是列表 `1fr` 加详情 360，间距 24。详情在宽屏贴顶常驻；没有选中时，定时与待处理页由列表独占。动态与定时是单列，页头和列表同样最宽 760，右上的按钮与列表右缘对齐；动态页的标签选中项是 2px 墨色下划线。行尾的相对时间带「前」（「30 分钟前」），免得看成耗时。
- **设置弹窗**（2026-12-26 起照 Grok Bot）：居中，最大 940 × 720，`--surface` 底，没有顶栏，关闭按钮浮在右上角。左栏 224，一行一类，图标加名字，44 高，当前项 `--active`；和右栏之间一条 `--rule` 竖线。右栏先是页标题，下面一组一张卡，只在内部滚动，换类时外框不动。
- **断点**：
  - ≤1180：右栏变右侧抽屉，默认收起，带遮罩；页面详情推成一层，左上角有返回。
  - ≤900：单栏，没有底部标签栏。打开就是对话；bot 列表垫在下面（`--under` 底），从左边拉出，宽 82%（最多 352），对话往右让开、圆角 55（和 iPhone 屏幕一样）、盖一层 40% 的 `--surface`。列表的行高 48，只有 32 的头像和 17px 的名字；底部左边是账号，右边是已连应用的小胶囊。列表和对话顶上的圆按钮在同一高度：安全区下沿，没有安全区时留 12。主对话顶栏左右各一个 44 的圆底按钮，中间 52 的头像，下面一枚 32 高的名字胶囊，头像盖在上面，压住胶囊上沿 10。资料页、过程面板盖满整屏。
  - ≤600：手机。左右边距 16；设置从底部升起，顶上留 12，圆角只在上面，先是列表再点进各类，短下拉不画框；表格行变两行；触屏上的图标按钮放大到 44。
- **节奏**：以 4 为步长，常用 4 / 8 / 12 / 16 / 20 / 24 / 28 / 32。卡片间距 12，列表行高 34（侧栏）或 12 的上下内边距（表格行）。

## Elevation & Depth

深色里深度主要靠底色一档一档变亮，环用白色低透明（`--ring`、`--ring-strong` 随主题换），远处的柔影仍只给真正浮起的东西。

深度靠阴影层表达，分三级。纸色与白色两层底本身就构成第一层分层：侧栏是纸，工作区是白纸。

### Shadow Vocabulary
- **环** (`--ring: 0 0 0 1px rgb(0 0 0 / 0.08)`)：卡片、标签、预设卡、键值对与快捷回复胶囊的边线。
- **控件环** (`--ring-control: 0 0 0 1px rgb(0 0 0 / 0.13)`)：按钮、输入框、下拉框，比卡片深一级。
- **墨环** (`--ring-strong: 0 0 0 1px var(--text)`)：输入框聚焦、预设被选中。
- **轻抬** (`--lift: 0 0 0 1px rgb(0 0 0 / 0.07), 0 1px 3px rgb(0 0 0 / 0.03)`)：独立白底动作卡与常规卡片。
- **浮起**：输入框是 `0 0 0 1px rgb(0 0 0 / 0.09), 0 2px 10px rgb(0 0 0 / 0.03)`（聚焦 `0.18` 环与 `0 2px 12px / 0.05`）；菜单是 `0 8px 24px / 0.12`；设置与 ⌘K 弹窗是 `0 24px 48–64px rgb(0 0 0 / 0.18)`。
- **遮罩**：抽屉用 `rgb(0 0 0 / 0.28)`，弹窗 `::backdrop` 用 0.32。

### Named Rules
**阴影描边规则。** 卡片、输入框、按钮、标签都不用 `border`，而是画 1px 零模糊的环。环的透明度随底色走，放在纸色侧栏上也不会发灰。列表行之间的分隔线和虚线框（空状态、添加卡）仍然用 `border`。

**真浮起规则。** 只有真正浮在别的东西之上的元素才有远处的柔影，也就是输入框、菜单和弹窗。

## Shapes

- 圆角分档：
  - 控件 8：按钮、输入框、导航行、标签页；
  - 卡片 16：卡片、菜单、表格容器；
  - 弹窗 20：设置、⌘K、展开的唤醒全文；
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
两态：平时是一行胶囊（28 圆角）：左边加号，中间文字，右边发送（在跑时是停止）。文字放不下一行、换行或有附件时长成 24 圆角的两行卡片，上面多行文字、下面工具行；窄屏聚焦或有字时也是卡片。两态共用同一组元素，切换用 180ms 指数缓出的高度过渡。`--card` 底加一圈环，聚焦时环变深。不放麦克风（系统键盘有听写）。不能发送时底变 `--raised`，发送按钮降到 35% 透明。软键盘弹起时输入框贴着键盘，底部不再留安全区。

### Cards / Containers
- **圆角** 16，**`--card` 底**，**轻抬**（`--lift`），没有 `border`。
- **会话顶栏**：浮在正文上，中间是名字：主对话是一枚胶囊（头像、名字、箭头；有事等你时箭头换成琥珀点，在跑时不变），支线与任务是标题加一行小字。到胶囊和按钮的下沿都是 `--surface` 实底，只在最下面 24（窄屏的支线与任务 16）渐隐，没有底线（`header-fade`）。点名字打开 bot 资料页。右边是「⋯」。
- **右栏分段**（2026-11-03 起不再是卡片，照新版 Claude 桌面端）：左边一条 `--border` 细线；每段 28 高的可折叠小标题（13，`--muted`，悬停变正文色），右边是数值；行 32 高、图标 16、一行截断、行尾 12 的淡字，悬停铺 `--hover-on-white`；段与段之间一条 `--border`。
- **设置组**（2026-12-26 起，设置弹窗与 bot 资料页共用）：`--muted` 小标题，下面一张 `--card` 底、`--shadow-ring` 的圆角卡片，卡里一行一项：左边名字加一句 `--muted` 说明，右边控件，行间一条 `--rule` 细线，最后一行没有线。手机上控件换到说明下一行（开关和短下拉除外）。提供商、环境变量、MCP 列表也放在卡片里。状态点：正常是绿，要处理是琥珀，出错是红。
- **应用**（设置弹窗「连接」）：清单一行 64 高，36 的方图标（圆角 `control`，`--raised` 底，暂时放名字首字）、名字、下面一个状态点加字。详情页图标 56、圆角 16，名字用页标题。工具分两组，组名左边一个箭头、右边 144 宽的下拉，展开的工具缩进 24，手机上不缩进。
- **你的时区**（设置弹窗「通用」）：和这台设备不是同一个钟时才出现的一个设置行，说明写现在按哪个算，右边一个小按钮「改成 X」。
- **点进下一页的行**（`LinkRow`）：名字加一句说明，右边一个 `--faint` 的小箭头，整行可点；就地展开的箭头转 90 度。
- **键值井**：`--raised` 底，8 圆角，用来展示来历、元信息这类只读键值（待处理、轨迹的详情）。
- **键值行**：记忆、定时的详情不用井，照 Claude 桌面设置页一行一项：左边 `--muted` 标签，右边值右对齐，行间 `--rule` 细线。这三页的列表也一样：节标题（16/600）下一行一项，行间只有细线，列名是并进节标题行的灰色小字，不画表头线。

### Navigation
- **侧栏行**：bot 行 58 高，16 圆角。悬停 `--hover`，当前项 `--active`；默认 bot 的小卡同一套颜色，20 圆角。状态点叠在头像右下角：只有等你时画，琥珀；运行中和空闲都不画。
- **bot 的脸**（`features/bots/face.ts`、`face-svg.tsx`）：每个 bot 一张简单图形的脸，十二种外形、十种颜色，新建时挑，之后能换；没挑过的由 id 定，换名字不变，默认 bot 是橙色气泡。新加颜色要让近黑字的对比度不低于 6（`face.test.ts` 守着），眼睛是白的，只有米白用近黑。配了头像图片就用图片。四档大小：sm 24、md 36、lg 56、xl 88。
- **对话顶上的名字（电脑）**：一枚胶囊，平时只有头像和名字；指着或用键盘选中时底色变 `--hover-on-white`，胶囊以中心为准往两边各长 10，头像和名字一起左移 10，右边露出一个 `--faint` 的箭头；移开时对称收回，180ms 指数缓出。都不参与排版，名字的宽度不变，不会因此变成省略号。手机上箭头一直在。
- **资料页（电脑）**：对话右侧一栏，左上角齿轮、右上角关闭，头像 60 和名字居中，下面两个胶囊标签（活动、资料库），高 28，选中是 `--active` 底，没选中只有 `--muted` 字。名字和简介看着是普通文字，点一下就能改，写着的时候才有框，简介右下角出字数。活动里简介、定时、权限各一节：节标题 13px 常规字重 `--muted`，和卡里的文字对齐，右边可带一个同样颜色的小动作；下面一张 16 圆角细环白卡，一行 52 高，控件直接在行里，下拉宽度跟着选中的字走；节与节隔 28（`features/bots/desktop-parts.tsx`，只给电脑用）。
- **bot 设置页（电脑）**：占满主区。顶上一条 124 高的封面，用这个 bot 的颜色调淡；内容 856 宽，头像压在封面下沿、靠左，底下一圈页面底色，往下是名字、两个胶囊标签（设置、知识）和同样的节。行左边的图标放在 28 见方的细环方框里；空的时候卡里居中一句 `--faint` 的话。
- **资料页（手机）**：点对话顶上的名字打开，bot 的设置也在里面，分三层，都在这一页里换，没有标签、没有换页动效。第一层左上角关闭、右上角「⋯」（排查问题、删除），大头像、名字、「编辑」，下面一张卡列定时、技能，一行一项：图标、名字，右边 `--muted` 写现在的状态，再一个箭头；权限两行单选，选中的右边打勾。往里的页左上角返回，标题居中。改了就存，编辑和换头像右上角有白底的「完成」。
- **资料库**（手机上是资料页往里的一页，电脑上是资料页的一个标签，2027-01-01 起照 Grok Bot）：整页 `--ground` 底（别的页是 `--surface`）。电脑上不换底色，筛选和搜索跟三个分类胶囊在同一行。右上角一枚 `--float` 胶囊放筛选、搜索两个图标，点搜索才出输入框；筛着星标时图标旁有一个墨点。下面全部、链接、文件三个胶囊，高 34，选中是 `--primary` 底配 `--on-primary` 字，没选中是 `--active` 底。条目按星标、本周、本月、更早的月份分组，`--faint` 的组名，一组一张 `--hover` 底、没有环的 16 圆角卡；一行是 28 见方的图标格、标题、`--muted` 小字（文件写「文件 · 时间」，链接写域名）、右边星标，行间 `--control` 细线从文字左缘画到卡片右缘。空的时候只有一块灰底的话。
- **对话不画过程**：只有说的话、任务卡片、要你答的问题和出错原因。在跑时一行「正在处理」。执行步骤在「⋯ › 执行步骤」和「排查问题」里。
- **对话与 worker**（2026-12-10，照 Orca Bots 在 bot 下分列 chat 与 worker）：
  - **叫法**（2026-12-26 起）：界面上 worker 一律叫「任务」，本文与代码里仍写 worker。下面一条是原来的说法，凡与此冲突的以此为准。
  - **原叫法**：「对话」是用户开、用户在里面说话的会话（主对话、支线对话）；「worker」是 bot 派出去干活的后台会话（`task.start`，会话 kind = `task`）。界面上对话不叫 thread / 会话 / 任务，worker 不叫任务 / 子会话。定时运行、主动看看这类看不见的后台会话归「运行记录」，不算 worker，不进侧栏。
  - **图标**：对话是 `chat`（对话气泡），worker 是 `worker`（扳手），都是 `components/icon.tsx` 里 1.5 描边的线描，16 框里画 14，`--muted`；侧栏、worker 页顶栏、⌘K、bot 面板「在做的事」与用量「最耗的」都用这两个，不用 emoji。
  - **状态点**：7px，叠在图标右下角，外圈 1.5px 是所在的底色。worker 运行中陶土橙呼吸点（陶土橙仍只表示在场 / 运行中）；在等你琥珀空心圈；没做完（停了、没完成）`--negative` 红点；交回或空闲 `--control` 中性灰点。对话只在运行中、在等你时有点，空闲不画。
  - **标题**：worker 显示标题本身，存量标题前的「任务·#短号」在界面上去掉（后端存的不改）；短号 `#xxxx` 是次要信息，等宽 `--faint` 小字：侧栏与回执里不显示（没有标题时才用它顶替），⌘K、面板里跟在标题后；窄屏的 worker 页顶栏只留 `#短号`。
  - **位置**：派它的那段对话里的任务卡片；资料页和侧栏都不列。
  - **任务页**：顶栏中间是标题，下面一行 bot 名和「任务 #短号」，左上角返回派它的对话。要你答复的提问固定在输入框上方，不用翻正文。不出开场白与起手胶囊。
  - **状态词**：这三种状态各只有一个说法，和状态点一套颜色（做完、受阻等结局另有自己的词，受阻也用红）：「等你」`--pill-wait-ink`、「运行中」`--accent`、「没做成」`--negative`（字色取 `features/sessions/worker.tsx` 的 `workerToneText`）。红色只给没做完和出错，在等你不用红。事项的「在等」是等别的人或事，不是等你，仍单独叫。
  - **在做的事**：对话末尾一行「正在处理：标题」和文字按钮「停止」，不带转圈；多件合成一行「正在处理 N 件事」，点开逐条列。在等你的单独一行「在等你：标题」。做完就消失，结果由 bot 自己的回复说。
  - **归档与删除**（2026-12-10，对话与 worker 同一套）：入口是侧栏行悬停的「⋯」与右键（同一个菜单），以及 worker 页和支线对话页顶栏右侧的「⋯」（手机上就是顶栏同一格）；主对话两个都没有。
    - **归档**：收进这个 bot 底下折起来的「已归档（n）」——对话与 worker 共用一组，先对话后 worker，worker 照样是扳手图标，整行 `--faint`、不画状态点；行菜单里是「取消归档」与「删除」。还在跑的不能直接归档：菜单项换成「停下并归档」，二次确认（说明会取消没跑完的这一轮与排着的消息）后先停再归档。
    - **删除**：二次确认，确定按钮用 danger 样式；在跑的先停下。删了的哪个列表都不再出现（侧栏、已归档、⌘K），内容不抹掉，命令行 `komo worker list --all` 看得到、`komo worker unarchive` 能拿回来；网页不给彻底清除。
    - 归档或删除的正是当前打开的这段：worker 回派它的对话，对话回 bot 主对话。已归档的页面能看不能说，输入框说明「取消归档后可以接着聊」。⌘K 只搜没归档的。
- **⌘K 搜索弹窗**：760 宽，距顶 12vh。顶上是 16px 的输入，下面一排类型标签（会话、记忆、定时），中间是分组结果（行高 40，圆角 10，选中行用 `--active` 底并在行尾显示回车图标），底部是快捷键提示，手机上隐藏。
- **设置弹窗**：左栏是白纸上的一列分节（当前项 `--active`，悬停 `--hover-on-white`），待处理数用红色计数，在等的用琥珀计数。

### Conversation
- **消息**：两边都是气泡，22 圆角，内边距 16 / 10，最宽 85%（不超过 640，手机 90%，`bot-width`）。bot 靠左，`--bot-bubble` 底，没有描边；用户靠右，`user-bubble`，和当前 bot 的头像同色。隔了 15 分钟以上再说话时，上面居中写一次时间（「今天 12:52」），气泡上不写。气泡下面没有按钮。电脑上悬停时在气泡外侧的下角出现三个 28 的图标按钮（bot 的在右：点表情、回复、「⋯」；用户的在左，顺序反过来）。手机上长按：后面 `--surface` 70% 加虚化，气泡留在原处，上面一排表情（胶囊，`--card`），下面菜单（22 圆角，行高 46）。点着的表情是气泡下面的小胶囊，`--raised` 底。回复某一句时，用户气泡里上面一段 75% 不透明的小字是引用，左边一条 2px 竖线。过程行（思考、调用）不进气泡。
- **唤醒与巡检提示**（`[唤醒 · …]`、`[后台任务 #…]`、`[监听 #…]` 与「主动看看」的内置提示）：不是用户写的话，不画成气泡；是一行描边胶囊小卡（首行文字 + 箭头，`--muted`），点开在下面的 `--raised` 块里看全文。
- **别的 bot 发来的消息**（提问、交给你、告知、答复）：不是气泡也不是胶囊小卡，是一张描边卡（`--surface` 底、`--border` 边、16 圆角）：头像、名字（半粗）、`off` 色的类型标签、右边淡色消息 id；下面一行 `--muted`「bot 发来的，不是你说的」，再下是正文。不用陶土橙。发件方那边只是一行 `--muted` 的「已问 X：…」。
- **空会话**（还没说过话，2026-12-10 起）：居中的 bot 头像、一句按 SOUL.md 生成的开场（24px，窄屏 20px，最宽 32em，`text-balance`），下面 2–3 条起手：描边胶囊（`--surface` 底、`--border` 环、`--muted` 字，悬停 `--hover` 与 `--text`），没有图标，不用陶土橙。点了只把那句话换进输入框，不自动发送。拿不到开场白时只有「有什么要我做的？」，没有胶囊。发出第一句话后回到输入框贴底的样子。
- **气泡里的正文**：15/26。链接是正文色配淡下划线；表格只用细横线，宽了在气泡里横向滚动。
- **一轮**：照 DeepSeek Harness 的 Chat。"已完成，用时 …"一行下面有一条细线，点它收起或展开这一轮的过程；回复始终可见，收起只收过程。相邻的思考与工具调用并成一组，组头是类别图标加活动摘要（"已搜索代码并读取文件"），悬停或展开时图标换成箭头；展开后每行"动作 · 详情"，默认 `--faint`、悬停变墨，行距 4，组头与内容 8，回复与过程行 12。调用再展开是 `--raised` 底的卡，命令在上可复制，输出在下是白底、横向滚动，卡下一个描边小药丸"查看"跳到轨迹。召回收成一行；插话带一个浅灰小标签。
- **轨迹**：标题旁"对话 / 轨迹"两个标签；改动是右上角一个图标按钮（方框里一个 ±），悬停出近黑底白字的提示（8 圆角，快捷键淡一档）。顶上一排工具（时长、轮次、调用）和搜索；时间概览是三条泳道（输入 / 模型 / 工具），墨色深浅区分，不另起色相，陶土橙只给正在跑的那格，拖选区间用一层极淡的墨色加两条细边。记录表一行一条：22px 的小方块图标（用户墨底白字，助手 `--active` 底，思考、系统、上下文描边），内容一行截断，右边四列数字；轮头吸顶。选中行左侧一条 2px 墨线。详情是浮起的白卡（`--lift`），标签页下划线式，窄屏从底部升起成 16 圆角的抽屉。
- **改动**：一轮末尾一张卡（`--ring`，12 圆角）：抬头 24px 描边小方块里一个图标、"N 个文件已更改"和合计，下面一行一个文件，目录 `--faint`、文件名墨色，增删数等宽小字；"新建 / 删除"是灰药丸。改动标签里一个文件一张卡，展开时抬头铺 `--raised`，下面是带新旧行号的 unified diff，hunk 头一行 `--raised` 底淡字。增删是全站陶土橙之外唯一另起色相的地方（2026-11-03，原先的单色看不出改了哪里）：加的行浅绿底、删的行浅红底，字仍是墨色；行号栏和 + / − 符号深一档（`--diff-*-gutter` / `--diff-*-ink`）；一段删行紧跟一段加行时两两配对，行内改了的那段再深一档（`--diff-*-hl`）；增删数 `+a` 绿、`−d` 红。新建的文件整段都是加的，正文不铺绿底，只留行号栏与符号的绿。
- **加载**：放平的灰条骨架，没有微光；出错和空状态都留在出问题的那一块里，一句话加一个动作。
- **等你点的卡片**（`features/cards/card-shell.tsx`）：描边卡，标题一行说清要做什么；确认卡三个按钮直接摆出来，邮件卡的「以后发给这个人不用问」收在「发送」旁的菜单里。命令用等宽字，全文可滚动。
  处理完就消失，只留一行 `--muted` 小字：邮件是回执，确认和连接是「点了哪个 · 做什么」（允许打勾，不允许打叉），不带命令原文，要看去执行步骤。
- **后台工作投进来的话与对话内的动作卡**（`docs/web.md` §21）：定时结果上面一行 `--muted` 的 label 来源小字；主动看看的建议就是一条普通的 bot 消息，没有卡和按钮。停住的运行（`IssueCard`）是第一档动作卡：`<article>` 配 `16px` 圆角、`--surface` 纯白底、`--lift` 轻抬、宽松留白（`px-5 py-4`），底部 `<footer>` 左右分列（左侧次动作白底淡边胶囊，右侧主动作墨黑胶囊）。提问（`AskCard`）是和 bot 的话同样的气泡：加粗的问句，隔开一点，下面选项一行一个，行首是 28 见方、8 圆角的字母格（A、B、C、D），推荐的那行行尾写灰字「推荐」，别的答案直接在输入框里打；只有同时等着几条提问时，卡片最后才有一行「自己填写」。任务里问的，上面一行 `--muted` 小字写是哪件事。不加图标、不加入场动画；只有「在跑」用陶土橙。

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
- **Do** 颜色只引用 `:root` 的语义 token。新增颜色先给浅色、深色各加一个值，再写进本文头部。
- **Do** 每处改动深浅两份、电脑和手机都看一遍。
- **Do** 用 1.5px 描边的内联 SVG 画图标（16px，`svg.i`）。
- **Do** 用产品自己的话写文案：界面用中文，术语与 `docs/komo_bot.md`、`docs/slim.md` 一致（约定、线索、目标、领域、对话、worker、插话）。
- **Do** 如实写数：没有的写"—"，零就写 0；估算的数在旁边说明口径。
- **Do** 键盘焦点一律画 `--focus` 蓝色 2px 描边。

### Don't:
- **Don't** 把陶土橙用在强调、选中态、完成反馈或开关上。
- **Don't** 在 bot 的脸、陶土橙、琥珀、失败红之外引入别的颜色，也别让中性灰带上色偏。
- **Don't** 给卡片、输入框、按钮写 `border`。
- **Don't** 用 emoji 或 Unicode 字符充当图标。
- **Don't** 加入场动画、回弹曲线或骨架微光。
- **Don't** 给只是放在原地的东西加柔影。

v0.8 之前的前端（`apps/app` 共享渲染层、dusk 暗色主题、叶隙光斑材质 `.komorebi-dapple`、变动余光、五级记忆光阶）随 v0.8 脚手架删除（`ddaaabeb`），要参考请看 git 历史。

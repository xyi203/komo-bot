import type { ReactNode, SVGProps } from "react";
import { cn } from "@/lib/utils";

// 图标取自 Lucide（lucide-static 1.91.0，ISC；部分图标源自 Feather，MIT），许可证见同目录 icon.LICENSE.txt。
// 只拷路径、不装依赖；24 网格、圆头圆角，描边统一 1.5（Lucide 原稿 2）。要加新图标：从 lucide.dev 找同风格的拷 <svg> 里的内容。
// 同一个意思只用一个图标、一个图标只表示一个意思（注释写着它表示什么）。
const PATHS = {
  // bot 本身
  "bot": <><path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2"/><path d="M20 14h2"/><path d="M15 13v2"/><path d="M9 13v2"/></>, // lucide: bot
  "plus": <><path d="M5 12h14"/><path d="M12 5v14"/></>, // lucide: plus
  "search": <><path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/></>, // lucide: search
  // 置顶、取消置顶
  "pin": <><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></>, // lucide: pin
  "pin-off": <><path d="M12 17v5"/><path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89"/><path d="m2 2 20 20"/><path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h11"/></>, // lucide: pin-off
  // 事项
  "target": <><circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><circle cx="12" cy="12" r="2"/></>, // lucide: target
  // 一次性定时、等待
  "clock": <><circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/></>, // lucide: clock
  // 通用设置
  "sliders": <><path d="M10 5H3"/><path d="M12 19H3"/><path d="M14 3v4"/><path d="M16 17v4"/><path d="M21 12h-9"/><path d="M21 19h-5"/><path d="M21 5h-7"/><path d="M8 10v4"/><path d="M8 12H3"/></>, // lucide: sliders-horizontal
  "chev-up": <><path d="m18 15-6-6-6 6"/></>, // lucide: chevron-up
  "down": <><path d="m6 9 6 6 6-6"/></>, // lucide: chevron-down
  "right": <><path d="m9 18 6-6-6-6"/></>, // lucide: chevron-right
  "menu": <><path d="M4 9h16"/><path d="M4 15h16"/></>, // 两道横线：打开 bot 列表
  "filter": <><path d="M2 5h20"/><path d="M6 12h12"/><path d="M9 19h6"/></>, // lucide: list-filter
  "left": <><path d="m15 18-6-6 6-6"/></>, // lucide: chevron-left
  // 发送
  "arrow-up": <><path d="m5 12 7-7 7 7"/><path d="M12 19V5"/></>, // lucide: arrow-up
  "arrow-left": <><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></>, // lucide: arrow-left
  "arrow-right": <><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></>, // lucide: arrow-right
  // 模型在思考
  "think": <><path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"/></>, // lucide: sparkle
  // 思考的兜底：trace 记录表里思考与模型调用（sparkles）挨着，单星和多星分不清，那里用灯泡
  "idea": <><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></>, // lucide: lightbulb
  // 模型：设置里的模型、trace 里的模型调用
  "model": <><path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"/><path d="M20 2v4"/><path d="M22 4h-4"/><circle cx="4" cy="20" r="2"/></>, // lucide: sparkles
  // 记忆
  "memory": <><path d="M2 6h4"/><path d="M2 10h4"/><path d="M2 14h4"/><path d="M2 18h4"/><rect width="16" height="20" x="4" y="2" rx="2"/><path d="M16 2v20"/></>, // lucide: notebook
  // 每日整理记忆
  "tidy": <><path d="m16 22-1-4"/><path d="M19 14a1 1 0 0 0 1-1v-1a2 2 0 0 0-2-2h-3a1 1 0 0 1-1-1V4a2 2 0 0 0-4 0v5a1 1 0 0 1-1 1H6a2 2 0 0 0-2 2v1a1 1 0 0 0 1 1"/><path d="M19 14H5l-1.973 6.767A1 1 0 0 0 4 22h16a1 1 0 0 0 .973-1.233z"/><path d="m8 22 1-4"/></>, // lucide: brush-cleaning
  // 命令、本地 MCP
  "term": <><path d="M12 19h8"/><path d="m4 17 6-6-6-6"/></>, // lucide: terminal
  // 跑代码
  "code": <><path d="m16 18 6-6-6-6"/><path d="m8 6-6 6 6 6"/></>, // lucide: code
  // 读、主动看看
  "eye": <><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/></>, // lucide: eye
  // 写与改
  "edit": <><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/></>, // lucide: pencil
  // 文件
  "book": <path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H19a1 1 0 0 1 1 1v18a1 1 0 0 1-1 1H6.5a1 1 0 0 1 0-5H20"/>, // lucide: book
  "file": <><path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/></>, // lucide: file
  // 执行步骤
  "steps": <><path d="M8 5h13"/><path d="M13 12h8"/><path d="M13 19h8"/><path d="M3 10a2 2 0 0 0 2 2h3"/><path d="M3 5v12a2 2 0 0 0 2 2h3"/></>, // lucide: list-tree
  // 改动
  "diff": <><path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M9 10h6"/><path d="M12 13V7"/><path d="M9 17h6"/></>, // lucide: file-diff
  // 关于
  "info": <><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></>, // lucide: info
  // 上下文
  "layers": <><path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z"/><path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12"/><path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"/></>, // lucide: layers
  // 系统提示
  "system": <><path d="M15 12h-5"/><path d="M15 8h-5"/><path d="M19 17V5a2 2 0 0 0-2-2H4"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"/></>, // lucide: scroll-text
  "sidebar": <><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></>, // lucide: panel-left
  "panel-right": <><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M15 3v18"/></>, // lucide: panel-right
  "x": <><path d="M18 6 6 18"/><path d="m6 6 12 12"/></>, // lucide: x
  // 工具与连接（MCP）
  "plug": <><path d="M12 22v-5"/><path d="M15 8V2"/><path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z"/><path d="M9 8V2"/></>, // lucide: plug
  // 保险库
  "vault": <><rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></>, // lucide: lock
  "list": <><path d="M3 5h.01"/><path d="M3 12h.01"/><path d="M3 19h.01"/><path d="M8 5h13"/><path d="M8 12h13"/><path d="M8 19h13"/></>, // lucide: list
  // 对话
  "chat": <><path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z"/></>, // lucide: message-square
  // worker：bot 派出去干活的后台会话，也用于协调子智能体
  "worker": <><circle cx="12" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><circle cx="18" cy="6" r="3"/><path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9"/><path d="M12 12v3"/></>, // lucide: git-fork
  "check": <><path d="M20 6 9 17l-5-5"/></>, // lucide: check
  "copy": <><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></>, // lucide: copy
  // 网页、远程 MCP
  "globe": <><circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/></>, // lucide: globe
  // 动态
  // 设置
  "gear": <><path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/></>, // lucide: settings
  // 重复的定时
  "loop": <><path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/></>, // lucide: repeat
  "pause": <><rect x="14" y="3" width="5" height="18" rx="1"/><rect x="5" y="3" width="5" height="18" rx="1"/></>, // lucide: pause
  "play": <><path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"/></>, // lucide: play
  "more": <><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/></>, // lucide: ellipsis
  // 消息旁的工具：点表情、更多表情、选择文字、回复、复制编号、朗读
  "smile": <><circle cx="12" cy="12" r="10"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><path d="M9 9h.01"/><path d="M15 9h.01"/></>, // lucide: smile
  "smile-plus": <><path d="M22 11v1a10 10 0 1 1-9-10"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><path d="M9 9h.01"/><path d="M15 9h.01"/><path d="M16 5h6"/><path d="M19 2v6"/></>, // lucide: smile-plus
  "text-cursor": <><path d="M17 22h-1a4 4 0 0 1-4-4V6a4 4 0 0 1 4-4h1"/><path d="M7 22h1a4 4 0 0 0 4-4v-1"/><path d="M7 2h1a4 4 0 0 1 4 4v1"/></>, // lucide: text-cursor
  "reply": <><path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/></>, // lucide: undo-2
  "hash": <><path d="M4 9h16"/><path d="M4 15h16"/><path d="M10 3 8 21"/><path d="m16 3-2 18"/></>, // lucide: hash
  "speaker": <><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/></>, // lucide: volume-2
  "trash": <><path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/></>, // lucide: trash-2
  // 停止：实心方块（配 solid），自绘
  "library": <><path d="m16 6 4 14"/><path d="M12 6v14"/><path d="M8 8v12"/><path d="M4 4v16"/></>, // lucide: library
  "star": <path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z"/>, // lucide: star
  "mail": <><path d="m22 7-8.991 5.727a2 2 0 0 1-2.009 0L2 7"/><rect x="2" y="4" width="20" height="16" rx="2"/></>, // lucide: mail
  "shield": <><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/></>, // lucide: shield-check
  "stop": <rect x="7" y="7" width="10" height="10" rx="1.5"/>,
} satisfies Record<string, ReactNode>;

export type IconName = keyof typeof PATHS;

/** 图标：描边跟随 `currentColor`；`solid` 用于实心的（停止键）。 */
export function Icon({
  name,
  solid = false,
  className,
  ...props
}: { name: IconName; solid?: boolean } & Omit<SVGProps<SVGSVGElement>, "name">) {
  return (
    <svg
      viewBox="0 0 24 24"
      aria-hidden="true"
      className={cn(
        "size-4 shrink-0 stroke-current [stroke-linecap:round] [stroke-linejoin:round]",
        solid ? "fill-current stroke-none" : "fill-none stroke-[1.5]",
        className,
      )}
      {...props}
    >
      {PATHS[name]}
    </svg>
  );
}

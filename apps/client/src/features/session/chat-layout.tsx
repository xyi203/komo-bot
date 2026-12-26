import { Link } from "@tanstack/react-router";
import { useState, type ReactNode, type RefObject } from "react";
import { Icon } from "@/components/icon";
import { useConnection } from "@/lib/connection";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 对话页的外框：顶上居中的名字，正文区，下面的输入框；`aside` 是桌面壳的内置浏览器（有才出现）。
 * 顶栏浮在正文上：左边返回、中间名字（`title` 给了就用它代替纯文字，见 bot-header.tsx）、右边几个按钮；
 * 它是 `--surface` 实底（2026-12-15 起；原来的渐隐让手机上滚过的字透出来、被压住半行），正文滚到它下面后底边出一条 1px 的线。
 * 给了 `hero`（还没说过话的新对话）就不画正文，标题与输入框一起居中，发出第一句话后由调用方去掉它，回到输入框在底部的样子。
 */
export function ChatLayout({
  name,
  title,
  backBot,
  backTo,
  backLabel,
  scroller,
  onScroll,
  aside,
  panel,
  corner,
  composer,
  hero,
  children,
}: {
  name: string;
  /** 代替纯文字名字的标题（bot 页是 bot 名加状态）。 */
  title?: ReactNode;
  /** 窄屏返回键回到哪个 bot 的会话；不给就回 bot 列表。 */
  backBot?: string;
  /** 窄屏返回键回到哪段会话（worker 回派它的支线 / worker）；给了优先于 `backBot`。 */
  backTo?: string;
  backLabel?: string;
  scroller?: RefObject<HTMLDivElement | null>;
  onScroll?: (el: HTMLDivElement) => void;
  aside?: ReactNode;
  /** 过程面板（有才出现）：占一列，宽度由面板自己定（默认 380，可拖）；≤1180 时面板自己浮在上面，不占列。 */
  panel?: ReactNode;
  /** 右上角的小按钮（桌面壳的浏览器开关）。 */
  corner?: ReactNode;
  composer: ReactNode;
  /** 居中的空状态：标题在上、输入框紧跟在下，整组略高于正中。 */
  hero?: ReactNode;
  children?: ReactNode;
}) {
  const [scrolled, setScrolled] = useState(false);
  return (
    <div
      className={cn(
        "grid h-full min-h-0 overflow-hidden",
        aside
          ? panel
            ? "grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] max-[1180px]:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]"
            : "grid-cols-[minmax(0,1fr)_minmax(0,1fr)]"
          : panel
            ? "grid-cols-[minmax(0,1fr)_auto] max-[1180px]:grid-cols-[minmax(0,1fr)]"
            : "grid-cols-[minmax(0,1fr)]",
      )}
    >
      <div className="relative flex min-h-0 min-w-0 flex-col">
        <div
          className={cn(
            "absolute inset-x-0 top-0 z-20 grid h-16 grid-cols-[minmax(max-content,1fr)_minmax(0,auto)_minmax(max-content,1fr)] items-center gap-2 bg-surface px-4 transition-shadow narrow:px-1.5",
            scrolled && !hero && "shadow-[0_1px_0_var(--color-rule)]",
          )}
        >
          {/* 任务、支线对话总有返回；主对话只在窄屏上有（回首页） */}
          <BackButton backTo={backTo} backBot={backBot} label={backLabel} />
          <header className="flex min-w-0 items-center justify-center">
            <h1 className="m-0 flex max-w-full min-w-0 text-body font-medium">{title ?? name}</h1>
          </header>
          <div className="flex shrink-0 items-center justify-end gap-1">{corner}</div>
        </div>
        {hero ? (
          <div className="flex min-h-0 flex-1 flex-col justify-center-safe overflow-auto pt-16 pb-[14vh] keyboard:justify-end keyboard:pb-0">
            <div className="mb-7 px-8 text-center max-[600px]:px-4">{hero}</div>
            <ConnectionNotice />
            {composer}
          </div>
        ) : (
          <>
            <div
              ref={scroller}
              onScroll={(event) => {
                const el = event.currentTarget;
                setScrolled(el.scrollTop > 4);
                onScroll?.(el);
              }}
              className="min-h-0 flex-1 overflow-auto px-8 pt-20 pb-6 max-[600px]:px-4 max-[600px]:pb-4"
            >
              <div className="mx-auto max-w-180">{children}</div>
            </div>
            <ConnectionNotice />
            {composer}
          </>
        )}
      </div>
      {aside}
      {panel}
    </div>
  );
}

function BackButton({ backTo, backBot, label }: { backTo?: string; backBot?: string; label?: string }) {
  const className =
    "grid size-9 shrink-0 place-items-center rounded-full bg-card text-text no-underline shadow-ring transition-colors hover:bg-hover-on-white narrow:size-11";
  const icon = <Icon name="left" className="size-5" />;
  if (backTo) {
    const text = label ?? m.worker_back();
    return (
      <Link to="/sessions/$sessionId" params={{ sessionId: backTo }} aria-label={text} title={text} className={className}>
        {icon}
      </Link>
    );
  }
  if (backBot) {
    const text = label ?? m.nav_back_bot();
    return (
      <Link to="/bots/$id" params={{ id: backBot }} aria-label={text} title={text} className={className}>
        {icon}
      </Link>
    );
  }
  return (
    <span>
      <Link to="/bots" aria-label={m.nav_back_bots()} title={m.nav_back_bots()} className={cn(className, "hidden narrow:grid")}>
        {icon}
      </Link>
    </span>
  );
}

/** 加载：最终布局里放平的灰条，不做微光。 */
export function SkeletonThread() {
  const bar = (width: string, extra = "") => <span className={`mb-3 block h-3.5 rounded-xs bg-active ${extra}`} style={{ width }} />;
  return (
    <div className="pt-6">
      <div className="mb-5 flex justify-end">
        <span className="block h-10 rounded-[16px] bg-active" style={{ width: "46%" }} />
      </div>
      {bar("92%")}
      {bar("78%")}
      {bar("40%")}
      {bar("30%", "mt-4.5")}
      {bar("88%")}
      {bar("64%")}
    </div>
  );
}

/** 输入框上方的一行连接提示：连不上或事件流断了才出现，连上后自己消失；不挡输入，发送失败有各自的重试。 */
function ConnectionNotice() {
  const problem = useConnection();
  if (!problem) return null;
  return (
    <p role="status" className="shrink-0 px-8 pb-2 text-center text-label text-muted max-[600px]:px-3">
      <span aria-hidden="true" className={cn("mr-2 inline-block size-1.5 rounded-full align-middle", problem === "down" ? "bg-negative" : "bg-wait-dot")} />
      {problem === "down" ? m.conn_notice_down() : m.conn_retrying()}
    </p>
  );
}

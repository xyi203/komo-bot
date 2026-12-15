import { Link } from "@tanstack/react-router";
import { useState, type ReactNode, type RefObject } from "react";
import { Icon } from "@/components/icon";
import { useConnection } from "@/lib/connection";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 对话页的外框：左上角的名字，正文区，下面的输入框；`aside` 是桌面壳的内置浏览器（有才出现）。
 * 名字照 Claude 桌面端放左上角、不加框，`title` 给了就用它代替纯文字（对话页是带下拉箭头的对话菜单）。
 * 顶栏浮在正文上（docs/redesign-product.md §4.2）：窄屏的返回键、bot 名胶囊（带对话名）、模型胶囊、右边的按钮排在同一行；
 * 它是 `--surface` 实底（2026-12-15 起；原来的渐隐让手机上滚过的字透出来、被压住半行），正文滚到它下面后底边出一条 1px 的线。
 * 给了 `hero`（还没说过话的新对话）就不画正文，标题与输入框一起居中，发出第一句话后由调用方去掉它，回到输入框在底部的样子。
 */
export function ChatLayout({
  name,
  title,
  model,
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
  /** 名字后面的模型胶囊。 */
  model?: ReactNode;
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
            "absolute inset-x-0 top-0 z-20 flex h-14 items-center gap-1 bg-surface pr-4 pl-[calc(1rem+var(--shell-left,0px))] transition-shadow narrow:pr-2 narrow:pl-1",
            scrolled && !hero && "shadow-[0_1px_0_var(--color-border)]",
          )}
        >
        {/* 窄屏：左上角返回（单栏下对话页是全屏的，没有别处可回）：bot 的主会话回 bot 列表，worker 等会话回派它的 bot */}
        {(() => {
          const className =
            "hidden size-11 shrink-0 place-items-center rounded-full text-muted no-underline transition-colors active:bg-hover narrow:grid";
          const icon = <Icon name="left" className="size-5" />;
          return backTo ? (
            <Link to="/sessions/$sessionId" params={{ sessionId: backTo }} aria-label={backLabel ?? m.worker_back()} title={backLabel ?? m.worker_back()} className={className}>
              {icon}
            </Link>
          ) : backBot ? (
            <Link to="/bots/$id" params={{ id: backBot }} aria-label={backLabel ?? m.nav_back_bot()} title={backLabel ?? m.nav_back_bot()} className={className}>
              {icon}
            </Link>
          ) : (
            <Link to="/bots" aria-label={m.nav_back_bots()} title={m.nav_back_bots()} className={className}>
              {icon}
            </Link>
          );
        })()}
        <header className="flex h-8 min-w-0 flex-1 items-center gap-1">
          <h1 className={cn("m-0 min-w-0 shrink text-body font-medium", title ? "flex" : "truncate px-2")}>{title ?? name}</h1>
          {model}
        </header>
        {corner && <div className="flex shrink-0 items-center gap-1">{corner}</div>}
        </div>
        {hero ? (
          <div className="flex min-h-0 flex-1 flex-col justify-center-safe overflow-auto pt-14 pb-[14vh] keyboard:justify-end keyboard:pb-0">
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
              className="min-h-0 flex-1 overflow-auto px-8 pt-18 pb-6 max-[600px]:px-4 max-[600px]:pb-4"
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

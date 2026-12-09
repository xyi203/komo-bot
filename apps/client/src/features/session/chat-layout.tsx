import { Link } from "@tanstack/react-router";
import type { ReactNode, RefObject } from "react";
import { Icon } from "@/components/icon";
import { useConnection } from "@/lib/connection";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 对话页的外框：左上角的名字，正文区，下面的输入框；`aside` 是桌面壳的内置浏览器（有才出现）。
 * 名字照 Claude 桌面端放左上角、不加框，`title` 给了就用它代替纯文字（对话页是带下拉箭头的对话菜单）。
 * 顶栏是实底的一行（占 56 高，不浮在正文上）：窄屏的返回键、名字、右边的按钮排在同一行，正文从它下面开始滚，下沿再叠一小段渐隐，滚上去的字不会透到名字后面。
 * 给了 `hero`（还没说过话的新对话）就不画正文，标题与输入框一起居中，发出第一句话后由调用方去掉它，回到输入框在底部的样子。
 */
export function ChatLayout({
  name,
  title,
  backBot,
  scroller,
  onScroll,
  aside,
  panel,
  corner,
  composer,
  hero,
  heroFooter,
  children,
}: {
  name: string;
  /** 代替纯文字名字的标题（bot 页是 bot 名加状态）。 */
  title?: ReactNode;
  /** 窄屏返回键回到哪个 bot 的会话；不给就回 bot 列表。 */
  backBot?: string;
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
  /** hero 模式下输入框下面的东西（常用操作）。 */
  heroFooter?: ReactNode;
  children?: ReactNode;
}) {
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
        <div className="relative z-20 flex h-14 shrink-0 items-center gap-1 bg-surface pr-4 pl-4 narrow:pr-2 narrow:pl-1">
        {/* 窄屏：左上角返回（单栏下对话页是全屏的，没有别处可回）：bot 的主会话回 bot 列表，worker 等会话回派它的 bot */}
        {(() => {
          const className =
            "hidden size-11 shrink-0 place-items-center rounded-full text-muted no-underline transition-colors active:bg-hover narrow:grid";
          const icon = <Icon name="left" className="size-5" />;
          return backBot ? (
            <Link to="/bots/$id" params={{ id: backBot }} aria-label={m.nav_back_bot()} title={m.nav_back_bot()} className={className}>
              {icon}
            </Link>
          ) : (
            <Link to="/bots" aria-label={m.nav_back_bots()} title={m.nav_back_bots()} className={className}>
              {icon}
            </Link>
          );
        })()}
        <header className="flex h-8 min-w-0 flex-1 items-center">
          <h1 className={cn("max-w-full min-w-0 text-body font-medium", title ? "flex" : "truncate px-2")}>{title ?? name}</h1>
        </header>
        {corner && <div className="flex shrink-0 items-center gap-1">{corner}</div>}
        <div aria-hidden="true" className="pointer-events-none absolute inset-x-0 top-full h-4 bg-linear-to-b from-surface to-transparent" />
        </div>
        {hero ? (
          <div className="flex min-h-0 flex-1 flex-col justify-center overflow-auto pb-[14vh]">
            <div className="mb-7 px-8 text-center max-[600px]:px-4">{hero}</div>
            <ConnectionNotice />
            {composer}
            {heroFooter}
          </div>
        ) : (
          <>
            <div
              ref={scroller}
              onScroll={onScroll ? (event) => onScroll(event.currentTarget) : undefined}
              className="min-h-0 flex-1 overflow-auto px-8 pt-4 pb-6 max-[600px]:px-4 max-[600px]:pb-4"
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

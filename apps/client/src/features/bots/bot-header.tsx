import type { BotRow } from "@komo/protocol";
import { cn } from "@/lib/utils";
import { needsOwner, statusLabel } from "./model";

/**
 * bot 会话的顶栏（docs/lean.md §9.7）：bot 名后面只跟一个状态点（文字给读屏与悬停提示）；下一次 automation 的时间在活动面板里，不在顶栏。
 * 状态点与侧栏一致：在等你的琥珀空心圈，在跑的橙点呼吸；在等你时额外写出状态，提醒更醒目。
 */
export function BotHeader({ bot }: { bot: BotRow }) {
  const waiting = needsOwner(bot.status);
  const status = statusLabel(bot.status);
  return (
    <span className="flex min-w-0 items-center gap-2 px-2" title={status}>
      <span className="truncate">{bot.name}</span>
      <span className="flex shrink-0 items-center gap-1.5 text-small font-normal text-muted">
        {waiting ? (
          <span aria-hidden="true" className="size-2 rounded-full border-2 border-wait-dot" />
        ) : bot.running ? (
          <span aria-hidden="true" className="size-2 animate-breathe rounded-full bg-accent" />
        ) : null}
        <span className={cn(waiting ? "font-medium text-pill-wait-ink max-[600px]:sr-only" : "sr-only")}>{status}</span>
      </span>
    </span>
  );
}

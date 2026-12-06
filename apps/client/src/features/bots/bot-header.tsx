import type { BotRow } from "@komo/protocol";
import { cn } from "@/lib/utils";
import { needsOwner, nextAutomationText, statusLabel } from "./model";

/**
 * bot 会话的顶栏（docs/lean.md §9.7）：bot 名、状态、下一次 automation 的时间。暂停与 bot 之间交接是第二版，这里不画。
 * 状态的圈与 bot 列一致：在等你的琥珀空心圈，在跑的橙点呼吸。
 */
export function BotHeader({ bot }: { bot: BotRow }) {
  const next = nextAutomationText(bot);
  const waiting = needsOwner(bot.status);
  const status = statusLabel(bot.status);
  return (
    <span className="flex min-w-0 items-baseline gap-2.5 px-2">
      <span className="truncate">{bot.name}</span>
      <span className="flex shrink-0 items-center gap-1.5 text-small font-normal text-muted">
        {waiting ? (
          <span aria-hidden="true" className="size-2 rounded-full border-2 border-wait-dot" />
        ) : bot.running ? (
          <span aria-hidden="true" className="size-2 animate-breathe rounded-full bg-accent" />
        ) : null}
        <span className={cn("max-[600px]:sr-only", waiting && "font-medium text-pill-wait-ink")}>{status}</span>
      </span>
      {next && <span className="truncate text-small font-normal text-faint max-[700px]:hidden">{next}</span>}
    </span>
  );
}

import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/** bot 的名字；默认 bot 后面跟一枚 Komo 圆章，改了名、换了头像也认得出是它。 */
export function BotName({ bot, className }: { bot: { name: string; default: boolean }; className?: string }) {
  return (
    <span className={cn("flex min-w-0 items-center gap-1.5", className)}>
      <span className="min-w-0 truncate">{bot.name}</span>
      {bot.default && <KomoMark />}
    </span>
  );
}

/** 墨色圆章里一枚 Komo 标志：陶土橙只留给「在场」和「运行中」（DESIGN.md 叶隙光规则）。 */
export function KomoMark({ className }: { className?: string }) {
  return (
    <span role="img" aria-label={m.bot_komo_mark()} title={m.bot_komo_mark()} className={cn("inline-block size-4 shrink-0", className)}>
      <svg viewBox="0 0 28 28" aria-hidden="true" className="block size-full">
        <circle cx="14" cy="14" r="14" className="fill-text" />
        <g className="fill-surface">
          <circle cx="11.8" cy="13" r="5.6" />
          <circle cx="19.4" cy="17.8" r="3.2" />
          <circle cx="19" cy="9" r="2" />
        </g>
      </svg>
    </span>
  );
}

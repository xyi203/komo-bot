import { useBots } from "@komo/api";
import type { BotRow } from "@komo/protocol";
import { useMemo } from "react";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { avatarUrl, botLooks, pickedLook } from "./face";
import { FaceSvg } from "./face-svg";

const SIZE = { sm: "size-6", md: "size-9", lg: "size-14", xl: "size-22" } as const;

type Who = Pick<BotRow, "name" | "avatar"> & { id?: string; default?: boolean };

/** bot 头像。默认 bot 的右下角压一枚星形圆章，改了名、换了脸也认得出；那个角另有按钮、或者不需要再认时用 `mark={false}` 去掉。 */
export function BotAvatar({ bot, size = "md", mark = true, className }: { bot: Who; size?: keyof typeof SIZE; mark?: boolean; className?: string }) {
  const box = cn("shrink-0", SIZE[size], className);
  if (!bot.default || !mark) return <Face bot={bot} className={box} />;
  return (
    <span className={cn("relative block @container-size", box)}>
      <Face bot={bot} className="komo-mark-cut size-full" />
      <KomoMark />
    </span>
  );
}

/**
 * `avatar` 是图片地址就用图片，否则每个 bot 一张脸（face.ts）。
 * 只有名字、没有 id 的地方（bot 之间的来信）按名字认；认不出来的（已删的 bot）用中性的首字圆。
 */
function Face({ bot, className }: { bot: Who; className: string }) {
  const bots = useBots().data?.bots;
  const looks = useMemo(() => botLooks(bots ?? []), [bots]);
  const url = avatarUrl(bot.avatar);
  if (url) return <img src={url} alt="" className={cn("rounded-full object-cover", className)} />;
  const id = bot.id ?? bots?.find((row) => row.name === bot.name)?.id;
  const look = pickedLook(bot.avatar) ?? (id ? looks.get(id) : undefined);
  if (look) return <FaceSvg look={look} className={className} />;
  return (
    <span aria-hidden="true" className={cn("grid place-items-center rounded-full bg-active text-small font-semibold text-pill-ink", className)}>
      {Array.from(bot.name.trim())[0]?.toUpperCase() ?? "?"}
    </span>
  );
}

/** 墨色圆章里一颗反白的星，照 Grok Bot。陶土橙只留给「在场」和「运行中」（DESIGN.md 叶隙光规则）。 */
function KomoMark() {
  return (
    <svg viewBox="0 0 28 28" role="img" aria-label={m.bot_komo_mark()} className="absolute top-[86%] left-[86%] size-[max(30cqw,10px)] -translate-1/2">
      <title>{m.bot_komo_mark()}</title>
      <circle cx="14" cy="14" r="14" className="fill-text" />
      <path d="M14.00 6.90L16.17 11.31L21.04 12.01L17.52 15.44L18.35 20.29L14.00 18.00L9.65 20.29L10.48 15.44L6.96 12.01L11.83 11.31Z" strokeWidth="2" strokeLinejoin="round" className="fill-surface stroke-surface" />
    </svg>
  );
}

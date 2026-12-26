import { useBots } from "@komo/api";
import type { BotRow } from "@komo/protocol";
import { useMemo } from "react";
import { cn } from "@/lib/utils";
import { assignFaces } from "./face";
import { FaceSvg } from "./face-svg";

const SIZE = { sm: "size-6", md: "size-9", lg: "size-14", xl: "size-22" } as const;

/**
 * bot 头像：`avatar` 是图片地址就用图片，否则每个 bot 一张脸（face.ts）。
 * 只有名字、没有 id 的地方（bot 之间的来信）按名字认；认不出来的（已删的 bot）用中性的首字圆。
 */
export function BotAvatar({ bot, size = "md", className }: { bot: Pick<BotRow, "name" | "avatar"> & { id?: string }; size?: keyof typeof SIZE; className?: string }) {
  const bots = useBots().data?.bots;
  const faces = useMemo(() => assignFaces(bots ?? []), [bots]);
  const url = bot.avatar && /^(https?:|data:image\/|\/)/.test(bot.avatar) ? bot.avatar : undefined;
  const box = cn("shrink-0", SIZE[size], className);
  if (url) return <img src={url} alt="" className={cn("rounded-full object-cover", box)} />;
  const id = bot.id ?? bots?.find((row) => row.name === bot.name)?.id;
  const face = id ? faces.get(id) : undefined;
  if (face) return <FaceSvg face={face} className={box} />;
  return (
    <span aria-hidden="true" className={cn("grid place-items-center rounded-full bg-active text-small font-semibold text-pill-ink", box)}>
      {Array.from(bot.name.trim())[0]?.toUpperCase() ?? "?"}
    </span>
  );
}

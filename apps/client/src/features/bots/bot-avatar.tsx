import type { BotRow } from "@komo/protocol";
import { cn } from "@/lib/utils";

/**
 * bot 头像：名字的第一个字放在灰底圆里（`avatar` 是图片地址时用图片）。不用 emoji，不用陶土橙——橙色只留给在场 / 运行中。
 */
export function BotAvatar({ bot, size = "md", className }: { bot: Pick<BotRow, "name" | "avatar">; size?: "md" | "lg"; className?: string }) {
  const url = bot.avatar && /^(https?:|data:image\/|\/)/.test(bot.avatar) ? bot.avatar : undefined;
  const box = size === "lg" ? "size-14 text-[22px]" : "size-8 text-label";
  if (url) return <img src={url} alt="" className={cn("shrink-0 rounded-full object-cover", box, className)} />;
  const initial = Array.from(bot.name.trim())[0]?.toUpperCase() ?? "?";
  return (
    <span aria-hidden="true" className={cn("grid shrink-0 place-items-center rounded-full bg-active font-semibold text-pill-ink", box, className)}>
      {initial}
    </span>
  );
}

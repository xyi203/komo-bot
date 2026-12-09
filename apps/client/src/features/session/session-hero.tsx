import type { BotRow } from "@komo/protocol";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { m } from "@/paraglide/messages.js";

/**
 * 空对话的 hero（docs/redesign-product.md §4.4）：bot 头像加一句「有什么要我做的？」，不放写死的通用起手胶囊。
 * 按 SOUL.md 第一段生成开场白要等后端给接口；现在拿不到，就只放这一句。
 */
export function SessionHero({ bot }: { bot?: BotRow }) {
  return (
    <div className="flex flex-col items-center gap-4">
      {bot && <BotAvatar bot={bot} size="lg" />}
      <h2 className="m-0 text-[24px] leading-8 font-medium tracking-[-0.01em] text-text max-[600px]:text-[20px] max-[600px]:leading-7">{m.hero_ask()}</h2>
    </div>
  );
}

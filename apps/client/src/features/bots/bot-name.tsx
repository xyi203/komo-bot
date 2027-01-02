import { cn } from "@/lib/utils";

/** bot 的名字，放不下时省略。默认 bot 的标志在头像上（`bot-avatar.tsx`）。 */
export function BotName({ bot, className }: { bot: { name: string }; className?: string }) {
  return <span className={cn("block min-w-0 truncate", className)}>{bot.name}</span>;
}

import type { BotRow } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { cn } from "@/lib/utils";
import { needsOwner, statusLabel } from "./model";

/**
 * 对话顶栏左边的胶囊（docs/redesign-product.md §4.2）：bot 名、状态点、对话名。主对话里 bot 名就是标题；worker 等会话里点 bot 名回它的主对话。
 * 状态点与侧栏一致：在等你的琥珀空心圈，在跑的橙点呼吸；空闲不画，状态文字给读屏与悬停提示。
 */
export function BotHeader({ bot, chat, main }: { bot?: BotRow; chat: string; main: boolean }) {
  const waiting = !!bot && needsOwner(bot.status);
  const status = bot ? statusLabel(bot.status) : "";
  return (
    <span className="flex h-8 max-w-full min-w-0 items-center gap-2 rounded-full bg-raised px-3.5" title={status || undefined}>
      {bot &&
        (main ? (
          <span className="shrink-0 text-text">{bot.name}</span>
        ) : (
          <Link to="/bots/$id" params={{ id: bot.id }} className="shrink-0 text-text no-underline hover:underline hover:underline-offset-3">
            {bot.name}
          </Link>
        ))}
      {waiting ? (
        <span role="img" aria-label={status} className="size-2 shrink-0 rounded-full border-2 border-wait-dot" />
      ) : bot?.running ? (
        <span role="img" aria-label={status} className="size-2 shrink-0 animate-breathe rounded-full bg-accent" />
      ) : null}
      {bot && (
        <span aria-hidden="true" className="text-faint">
          /
        </span>
      )}
      <span className={cn("truncate font-normal", bot ? "text-muted" : "text-text")}>{chat}</span>
    </span>
  );
}

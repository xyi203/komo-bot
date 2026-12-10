import type { BotRow } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { Icon } from "@/components/icon";
import { WorkerMark } from "@/features/sessions/worker";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { needsOwner, statusLabel } from "./model";

/** worker 页顶栏多出来的：短号与派它的那段对话（`session` 是支线 / 别的 worker，`bot` 是某个 bot 的主对话）。 */
export interface WorkerHeader {
  handle: string;
  back?: { session?: string; bot?: string; label: string };
}

/**
 * 对话顶栏左边的胶囊（docs/redesign-product.md §4.2）：bot 名、状态点、对话名。主对话里 bot 名就是标题；worker 等会话里点 bot 名回它的主对话。
 * 状态点与侧栏一致：在等你的琥珀空心圈，在跑的橙点呼吸；空闲不画，状态文字给读屏与悬停提示。
 * worker 页（DESIGN.md「对话与 worker」）：名字前是 worker 图标，后面 `--faint` 的「worker · #短号」；胶囊右边一个安静的「← 派它的对话名」链接。
 */
export function BotHeader({ bot, chat, main, worker }: { bot?: BotRow; chat: string; main: boolean; worker?: WorkerHeader }) {
  const waiting = !!bot && needsOwner(bot.status);
  const status = bot ? statusLabel(bot.status) : "";
  const back = worker?.back;
  const backClass =
    "flex h-8 min-w-0 shrink items-center gap-1 rounded-full px-2.5 text-label text-muted no-underline transition-colors hover:bg-hover hover:text-text narrow:hidden";
  const backInner = (
    <>
      <Icon name="arrow-left" className="size-3.5" />
      <span className="truncate">{back?.label}</span>
    </>
  );
  return (
    <span className="flex min-w-0 items-center gap-1">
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
        {worker && <WorkerMark className="-mr-1" />}
        <span className={cn("truncate font-normal", bot ? "text-muted" : "text-text")}>{chat}</span>
        {worker && (
          <span className="shrink-0 font-normal text-small text-faint">
            <span className="narrow:hidden">{m.worker_header_tag({ handle: worker.handle })}</span>
            <span className="hidden font-mono narrow:inline">#{worker.handle}</span>
          </span>
        )}
      </span>
      {back &&
        (back.bot ? (
          <Link to="/bots/$id" params={{ id: back.bot }} title={m.worker_back_to({ title: back.label })} className={backClass}>
            {backInner}
          </Link>
        ) : back.session ? (
          <Link to="/sessions/$sessionId" params={{ sessionId: back.session }} title={m.worker_back_to({ title: back.label })} className={backClass}>
            {backInner}
          </Link>
        ) : null)}
    </span>
  );
}

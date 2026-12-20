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
 * 对话顶栏左边的极简标题（无灰胶囊）：纯白顶栏直接排布文字与图标。
 * 主对话只显示 bot 名 + 状态点；支线在多 bot 下显示「bot 名 / 对话名」，单 bot 下直接显示干净的对话名；
 * worker 页显示 worker 图标 + 标题 + 淡色 `#短号` + 安静的「← 派它的对话名」链接。
 */
export function BotHeader({ bot, chat, main, single = false, worker }: { bot?: BotRow; chat: string; main: boolean; single?: boolean; worker?: WorkerHeader }) {
  const waiting = !!bot && needsOwner(bot.status);
  const status = bot ? statusLabel(bot.status) : "";
  const showBotPrefix = !!bot && (main || (!single && !worker) || (!single && !!worker));
  const showDivider = !!bot && !main && !single;
  const back = worker?.back;
  const backClass =
    "flex h-8 min-w-0 shrink items-center gap-1 rounded-control px-2 text-label text-muted no-underline transition-colors hover:bg-hover-on-white hover:text-text narrow:hidden";
  const backInner = (
    <>
      <Icon name="arrow-left" className="size-3.5" />
      <span className="truncate">{back?.label}</span>
    </>
  );
  return (
    <span className="flex min-w-0 items-center gap-2">
      <span className="flex h-8 max-w-full min-w-0 items-center gap-2 px-1" title={status || undefined}>
        {showBotPrefix &&
          bot &&
          (main ? (
            <span className="shrink-0 font-semibold text-text">{bot.name}</span>
          ) : (
            <Link to="/bots/$id" params={{ id: bot.id }} className={cn("shrink-0 text-muted no-underline hover:text-text hover:underline hover:underline-offset-3", worker && "narrow:hidden")}>
              {bot.name}
            </Link>
          ))}
        {main &&
          (waiting ? (
            <span role="img" aria-label={status} className="size-2 shrink-0 rounded-full border-2 border-wait-dot" />
          ) : bot?.running ? (
            <span role="img" aria-label={status} className="size-2 shrink-0 animate-breathe rounded-full bg-accent" />
          ) : null)}
        {showDivider && (
          <span aria-hidden="true" className={cn("text-faint", worker && "narrow:hidden")}>
            /
          </span>
        )}
        {worker && <WorkerMark ring="shadow-[0_0_0_1.5px_var(--color-surface)]" className="-mr-0.5" />}
        {(!main || !bot) && <span className={cn("truncate", worker || single ? "font-semibold text-text" : "font-medium text-text")}>{chat}</span>}
        {worker && (
          <span className="shrink-0 font-mono text-small font-normal text-faint narrow:hidden">#{worker.handle}</span>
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

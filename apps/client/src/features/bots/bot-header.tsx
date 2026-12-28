import type { BotRow } from "@komo/protocol";
import { Icon } from "@/components/icon";
import { workerToneLabel, workerToneText, type WorkerTone } from "@/features/sessions/worker";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { needsOwner, statusLabel } from "./model";

/** 名字、状态点。窄屏上头像在上面，名字自己是一枚小胶囊，紧贴在头像下面，不盖住头像。 */
const pill = "flex max-w-full min-w-0 items-center gap-2 narrow:relative narrow:-mt-0.5 narrow:h-8 narrow:rounded-full narrow:bg-float narrow:px-3.5 narrow:shadow-ring-control";

/** 任务页顶栏多出来的：短号与此刻的状态。 */
export interface TaskHeader {
  handle: string;
  tone?: WorkerTone;
}

/**
 * 对话顶栏中间的名字（docs/web.md §4），点 bot 的名字打开它的资料页：
 * 主对话是一枚胶囊（头像、名字、状态点），窄屏上是大头像下面一枚名字；支线和任务是标题在上，下面一行小字写归哪个 bot、任务的短号与状态。
 */
export function BotHeader({ bot, title, main, task, open, onOpen }: { bot?: BotRow; title: string; main: boolean; task?: TaskHeader; open: boolean; onOpen: () => void }) {
  const waiting = !!bot && needsOwner(bot.status);
  if (main && bot) {
    return (
      <button
        type="button"
        aria-expanded={open}
        title={open ? m.bot_panel_close() : waiting ? m.bot_panel_open_waiting() : m.bot_panel_open()}
        onClick={onOpen}
        className="flex h-10 max-w-full min-w-0 cursor-pointer items-center gap-2 rounded-full bg-float pr-3.5 pl-2 text-text shadow-ring-control transition-colors hover:bg-hover-on-white narrow:h-auto narrow:flex-col narrow:gap-0 narrow:rounded-none narrow:bg-transparent narrow:p-0 narrow:shadow-none"
      >
        <BotAvatar bot={bot} size="sm" className="narrow:size-13" />
        <span className={pill}>
        <span className="truncate text-read leading-5 font-semibold">{bot.name}</span>
        {waiting ? (
          <span role="img" aria-label={statusLabel(bot.status)} className="size-2 shrink-0 rounded-full bg-wait-dot" />
        ) : bot.running ? (
          <span role="img" aria-label={statusLabel(bot.status)} className="size-2 shrink-0 animate-breathe rounded-full bg-accent" />
        ) : (
          <Icon name="right" className="size-3 text-faint" />
        )}
        </span>
      </button>
    );
  }
  return (
    <span className="flex max-w-full min-w-0 flex-col items-center">
      <span className="max-w-full truncate text-read leading-5 font-semibold text-text">{title}</span>
      <span className="flex max-w-full min-w-0 items-center gap-1.5 text-small font-normal text-muted">
        {bot && (
          <button type="button" aria-expanded={open} title={open ? m.bot_panel_close() : m.bot_panel_open()} onClick={onOpen} className="relative min-w-0 cursor-pointer truncate hover:text-text hover:underline hover:underline-offset-3 narrow:after:absolute narrow:after:-inset-3">
            {bot.name}
          </button>
        )}
        {task && (
          <>
            <span className="shrink-0 tabular-nums">· {m.worker_header_tag({ handle: task.handle })}</span>
            {task.tone && <span className={`shrink-0 ${workerToneText(task.tone)}`}>· {workerToneLabel(task.tone)}</span>}
          </>
        )}
      </span>
    </span>
  );
}

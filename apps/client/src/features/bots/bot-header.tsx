import type { BotRow } from "@komo/protocol";
import { Icon } from "@/components/icon";
import { workerToneLabel, workerToneText, type WorkerTone } from "@/features/sessions/worker";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { needsOwner, statusLabel } from "./model";

/** 名字、等你的点。窄屏上头像在上面，名字自己是一枚小胶囊，上沿被头像压住一点。 */
const pill = "flex max-w-full min-w-0 items-center gap-2 narrow:-mt-2.5 narrow:h-8 narrow:rounded-full narrow:bg-float narrow:px-3.5 narrow:shadow-ring-control";

/** 宽屏上平时不画箭头，指着或用键盘选中时胶囊往右长出来；用负外边距抵掉长出的宽度，头像和名字不动。触屏没有指着，一直画。 */
const grow = "min-[901px]:pointer-fine:hover:-mr-5 min-[901px]:pointer-fine:hover:max-w-[calc(100%+1.25rem)] min-[901px]:pointer-fine:focus-visible:-mr-5 min-[901px]:pointer-fine:focus-visible:max-w-[calc(100%+1.25rem)] motion-safe:transition-[background-color,margin]";
const arrow = "flex shrink-0 justify-end overflow-hidden motion-safe:transition-[width] min-[901px]:-ml-2 min-[901px]:w-5 min-[901px]:pointer-fine:w-0 min-[901px]:pointer-fine:group-hover:w-5 min-[901px]:pointer-fine:group-focus-visible:w-5";

/** 任务页顶栏多出来的：短号与此刻的状态。 */
export interface TaskHeader {
  handle: string;
  tone?: WorkerTone;
}

/**
 * 对话顶栏中间的名字（docs/web.md §4），点 bot 的名字打开它的资料页：
 * 主对话是一枚胶囊（头像、名字、指着才有的箭头，有事等你时换成一个点；在跑不画，对话里有「正在处理」），窄屏上是大头像下面一枚名字；支线和任务是标题在上，下面一行小字写归哪个 bot、任务的短号与状态。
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
        className={cn("group flex h-10 max-w-full min-w-0 cursor-pointer items-center gap-2 rounded-full bg-float pr-3.5 pl-2 text-text shadow-ring-control hover:bg-hover-on-white narrow:h-auto narrow:flex-col narrow:gap-0 narrow:rounded-none narrow:bg-transparent narrow:p-0 narrow:shadow-none", !waiting && grow)}
      >
        <BotAvatar bot={bot} size="sm" className="narrow:relative narrow:size-13" />
        <span className={pill}>
        <span className="truncate text-read leading-5 font-semibold">{bot.name}</span>
        {waiting ? (
          <span role="img" aria-label={statusLabel(bot.status)} className="size-2 shrink-0 rounded-full bg-wait-dot" />
        ) : (
          <span className={arrow}>
            <Icon name="right" className="size-3 shrink-0 text-faint" />
          </span>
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

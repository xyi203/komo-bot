import type { BotRow } from "@komo/protocol";
import { Icon } from "@/components/icon";
import { workerToneLabel, workerToneText, type WorkerTone } from "@/features/sessions/worker";
import { useNarrow } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { BotName } from "./bot-name";
import { needsOwner, statusLabel } from "./model";

/** 名字、等你的点。窄屏上头像在上面，名字自己是一枚小胶囊，上沿被头像压住一点（默认 bot 少压 4px，圆章才不碰到字）。 */
const pill = "flex max-w-full min-w-0 items-center gap-2 narrow:-mt-2.5 narrow:h-8 narrow:rounded-full narrow:bg-float narrow:px-3.5 narrow:shadow-ring-control";

/** 宽屏上平时不画箭头，指着或用键盘选中时胶囊以中心为准往两边各长 10。长的只是底（`::before`），头像和名字左移同样多，箭头叠在右边空出的地方；都不参与排版，名字才不会被挤成省略号。触屏没有指着，一直画。 */
const grow = "min-[901px]:pointer-fine:relative min-[901px]:pointer-fine:isolate min-[901px]:pointer-fine:bg-transparent min-[901px]:pointer-fine:hover:bg-transparent min-[901px]:pointer-fine:shadow-none min-[901px]:pointer-fine:before:absolute min-[901px]:pointer-fine:before:inset-0 min-[901px]:pointer-fine:before:-z-10 min-[901px]:pointer-fine:before:rounded-full min-[901px]:pointer-fine:before:bg-float min-[901px]:pointer-fine:before:shadow-ring-control min-[901px]:pointer-fine:hover:before:-inset-x-2.5 min-[901px]:pointer-fine:hover:before:bg-hover-on-white min-[901px]:pointer-fine:focus-visible:before:-inset-x-2.5 min-[901px]:pointer-fine:focus-visible:outline-none min-[901px]:pointer-fine:focus-visible:before:outline-2 min-[901px]:pointer-fine:focus-visible:before:outline-offset-2 min-[901px]:pointer-fine:focus-visible:before:outline-focus motion-safe:before:transition-[left,right,background-color] before:duration-180 before:ease-out-expo";
const shift = "min-[901px]:pointer-fine:group-hover:-translate-x-2.5 min-[901px]:pointer-fine:group-focus-visible:-translate-x-2.5 motion-safe:transition-transform duration-180 ease-out-expo";
const arrow = "size-3 shrink-0 text-faint min-[901px]:pointer-fine:absolute min-[901px]:pointer-fine:left-full min-[901px]:pointer-fine:ml-2 min-[901px]:pointer-fine:opacity-0 min-[901px]:pointer-fine:group-hover:opacity-100 min-[901px]:pointer-fine:group-focus-visible:opacity-100 motion-safe:transition-opacity duration-180 ease-out-expo";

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
  const narrow = useNarrow();
  if (main && bot) {
    return (
      <button
        type="button"
        aria-expanded={open}
        title={open ? m.bot_panel_close() : waiting ? m.bot_panel_open_waiting() : m.bot_panel_open()}
        onClick={onOpen}
        className={cn("group flex h-10 max-w-full min-w-0 cursor-pointer items-center gap-2 rounded-full bg-float pr-3.5 pl-2 text-text shadow-ring-control hover:bg-hover-on-white narrow:h-auto narrow:flex-col narrow:gap-0 narrow:rounded-none narrow:bg-transparent narrow:p-0 narrow:shadow-none", !waiting && grow)}
      >
        <BotAvatar bot={bot} size="sm" mark={narrow} className={cn("narrow:relative narrow:size-13", !waiting && shift)} />
        <span className={cn(pill, bot.default && "narrow:-mt-1.5", !waiting && shift, !waiting && "min-[901px]:pointer-fine:relative")}>
        <BotName bot={bot} className="text-read leading-5 font-semibold" />
        {waiting ? (
          <span role="img" aria-label={statusLabel(bot.status)} className="size-2 shrink-0 rounded-full bg-wait-dot" />
        ) : (
          <Icon name="right" className={arrow} />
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

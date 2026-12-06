import type { BotRow } from "@komo/protocol";
import { useBots } from "@komo/api";
import { Link, useRouterState } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { botKeyOf } from "@/features/layout/paths";
import { errorText } from "@/lib/errors";
import { formatChatTime } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { needsOwner, statusLabel } from "./model";
import { NewBotDialog } from "./new-bot-dialog";

const row = "grid w-full cursor-pointer grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 rounded-inner px-2.5 py-2 text-left text-text no-underline transition-colors hover:bg-hover";

/**
 * bot 列（264 宽，只在 bot 页出现；docs/lean.md §9.7）：一个 Agent 一个 bot，需要主人的排前面，其余按最近活动（顺序由
 * `GET /v1/bots` 给）。一行：名字、最后活动的时间，下面一行状态——需要你处理 / 等你回答 / 运行中 / 空闲。没有多 chat 列表：
 * 点一行直接进这个 bot 的主会话。顶上的加号新建 bot。
 * 窄屏上它不常驻：只在 `/bots` 以 `full`（铺满一屏）出现，点一行进它的会话。
 */
export function BotColumn({ full }: { full?: boolean }) {
  const bots = useBots();
  const current = botKeyOf(useRouterState({ select: (s) => s.location.pathname }));
  const [creating, setCreating] = useState(false);
  return (
    <aside aria-label={m.nav_bots()} className={cn("flex min-h-0 flex-col border-r border-border bg-ground", full ? "min-w-0 flex-1 border-r-0" : "narrow:hidden")}>
      <header className="chats-header flex h-14 shrink-0 items-center pr-2 pl-4 text-section-title font-semibold">
        {m.nav_bots()}
        <button
          type="button"
          aria-label={m.bots_new()}
          title={m.bots_new()}
          onClick={() => setCreating(true)}
          className="ml-auto grid size-8 cursor-pointer place-items-center rounded-control text-muted transition-colors hover:bg-hover hover:text-text narrow:size-11"
        >
          <Icon name="plus" className="size-4" />
        </button>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3">
        {!bots.data && bots.isPending ? (
          <Skeleton />
        ) : !bots.data ? (
          <div className="mx-3 my-7 text-center text-label text-faint">
            <p className="mb-2">{m.bots_error({ message: errorText(bots.error) })}</p>
            <button type="button" className="cursor-pointer font-medium text-text underline underline-offset-3" onClick={() => void bots.refetch()}>
              {m.retry()}
            </button>
          </div>
        ) : (
          bots.data.bots.map((bot) => <BotItem key={bot.id} bot={bot} current={current === bot.id} />)
        )}
      </div>
      <NewBotDialog open={creating} onOpenChange={setCreating} />
    </aside>
  );
}

function BotItem({ bot, current }: { bot: BotRow; current: boolean }) {
  const status = statusLabel(bot.status);
  const waiting = needsOwner(bot.status);
  return (
    <Link to="/bots/$id" params={{ id: bot.id }} aria-current={current ? "page" : undefined} className={cn(row, current && "bg-active")}>
      <span className="truncate font-medium">{bot.id}</span>
      <span className="text-right text-small text-faint tabular-nums">{bot.last_message ? formatChatTime(bot.last_message_at) : ""}</span>
      <span className="flex min-w-0 items-center gap-1.5 text-small leading-[18px] text-faint">
        {waiting ? (
          <span role="img" aria-label={status} className="size-2 shrink-0 rounded-full border-2 border-wait-dot" />
        ) : bot.running ? (
          <span role="img" aria-label={status} className="size-2 shrink-0 animate-breathe rounded-full bg-accent" />
        ) : null}
        <span className={cn("truncate", waiting && "font-medium text-pill-wait-ink")}>{status}</span>
        {bot.default && <span className="shrink-0 text-faint">· {m.bots_default()}</span>}
      </span>
      <span />
    </Link>
  );
}

/** 加载：最终布局里放平的灰条，不做微光。 */
function Skeleton() {
  return (
    <div aria-hidden="true" className="px-2.5 pt-1">
      {[0, 1, 2].map((i) => (
        <div key={i} className="py-2">
          <span className="mb-1.5 block h-3.5 w-2/5 rounded-xs bg-active" />
          <span className="block h-3 w-3/5 rounded-xs bg-active" />
        </div>
      ))}
    </div>
  );
}

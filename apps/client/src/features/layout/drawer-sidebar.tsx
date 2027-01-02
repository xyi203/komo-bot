import type { BotRow } from "@komo/protocol";
import { useAuthMe, useMcp } from "@komo/api";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { BotName } from "@/features/bots/bot-name";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { openPalette } from "@/features/palette/store";
import { openSettings } from "@/features/settings/store";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotMenu } from "./bot-menu";
import { useSettingsProblem } from "./settings-problem";
import { StatusDot, useSidebarBots } from "./sidebar";
import { botRowLink } from "./tree";

/*
 * 窄屏的 bot 列表（docs/web.md §2）：垫在对话下面，从左边拉出来。顶上搜索、筛选、新建，中间置顶的 bot 和其他 bot，
 * 一行只有头像和名字，长按能置顶和取消；底下左边是账号（点开设置），右边是连着的应用。
 */

const FILTERS = {
  all: { label: m.nav_filter_all, match: () => true },
  waiting: { label: m.nav_filter_waiting, match: (bot: BotRow) => needsOwner(bot.status) },
  running: { label: m.nav_filter_running, match: (bot: BotRow) => bot.running },
} as const;
type Filter = keyof typeof FILTERS;

/** 圆底的图标按钮：和对话页左上角的菜单一样大、一样高。 */
const round = "size-11 bg-raised text-text shadow-ring hover:bg-hover narrow:after:inset-0";
const icon = "size-5 stroke-2";

export function DrawerSidebar() {
  const { pinned, others, current } = useSidebarBots();
  const [creating, setCreating] = useState(false);
  const [filter, setFilter] = useState<Filter>("all");
  const shown = others.filter(FILTERS[filter].match);
  return (
    // min-w-0：不写的话一行长名字会把整列撑宽，右半边被对话盖住
    <nav aria-label={m.nav_label()} className="flex min-h-0 min-w-0 flex-1 flex-col bg-under px-3 pt-[max(0.75rem,env(safe-area-inset-top))] pb-[max(0.75rem,var(--safe-bottom))]">
      <div className="flex h-11 shrink-0 items-center gap-2 px-1.5">
        <IconButton label={m.nav_search()} onClick={openPalette} className={cn(round, "mr-auto")}>
          <Icon name="search" className={icon} />
        </IconButton>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <IconButton label={filter === "all" ? m.nav_filter() : `${m.nav_filter()} · ${FILTERS[filter].label()}`} className={cn(round, filter !== "all" && "bg-primary text-on-primary hover:bg-primary-hover hover:text-on-primary")}>
              <Icon name="filter" className={icon} />
            </IconButton>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-44">
            <DropdownMenuRadioGroup value={filter} onValueChange={(value) => setFilter(value as Filter)}>
              {(Object.keys(FILTERS) as Filter[]).map((key) => (
                <DropdownMenuRadioItem key={key} value={key} className="h-11 text-read">
                  {FILTERS[key].label()}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>
        <IconButton label={m.bots_new()} onClick={() => setCreating(true)} className={round}>
          <Icon name="plus" className={icon} />
        </IconButton>
      </div>

      <div className="mt-6 flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain pb-2">
        {pinned.length > 0 && (
          <>
            <p className="m-0 mb-2 px-2 text-section-title text-muted">{m.nav_pinned()}</p>
            {pinned.map((bot) => (
              <BotRowLink key={bot.id} bot={bot} current={current === bot.id} />
            ))}
            <div aria-hidden="true" className="mx-2 my-2 h-px shrink-0 bg-rule" />
          </>
        )}
        {shown.map((bot) => (
          <BotRowLink key={bot.id} bot={bot} current={current === bot.id} />
        ))}
        {filter !== "all" && !shown.length && <p className="m-0 px-2 py-3 text-read text-muted">{m.nav_filter_empty()}</p>}
      </div>

      <div className="flex shrink-0 items-center justify-between gap-3 pt-2">
        <Account />
        <Apps />
      </div>
      <NewBotDialog open={creating} onOpenChange={setCreating} />
    </nav>
  );
}

function BotRowLink({ bot, current }: { bot: BotRow; current: boolean }) {
  const label = needsOwner(bot.status) || bot.running ? `${bot.name} · ${statusLabel(bot.status)}` : bot.name;
  return (
    <BotMenu bot={bot}>
      <Link {...botRowLink(bot.id)} aria-label={label} aria-current={current ? "page" : undefined} className={cn("flex h-12 min-w-0 shrink-0 items-center gap-3 rounded-card px-2 text-text no-underline transition-colors", current ? "bg-active" : "active:bg-hover")}>
        <span className="relative shrink-0">
          <BotAvatar bot={bot} className="size-8" />
          <StatusDot bot={bot} className={cn("absolute -right-0.5", bot.default ? "-top-0.5" : "-bottom-0.5", current ? "shadow-[0_0_0_2.5px_var(--color-active)]" : "shadow-[0_0_0_2.5px_var(--color-under)]")} />
        </span>
        <BotName bot={bot} className="text-[17px] leading-6" />
      </Link>
    </BotMenu>
  );
}

/** 左下角：账号的首字和名字，点开设置首页。本机访问没有账号，写「设置」。 */
function Account() {
  const me = useAuthMe().data;
  const { problem, label } = useSettingsProblem();
  const name = (me?.email ?? me?.subject)?.split("@")[0];
  return (
    <button type="button" aria-label={label} onClick={() => openSettings("general")} className="flex h-11 min-w-0 cursor-pointer items-center gap-3 rounded-full px-2 text-left text-text">
      <span className="relative grid size-8 shrink-0 place-items-center rounded-full bg-raised text-body font-semibold text-muted shadow-ring">
        {name ? Array.from(name)[0]?.toUpperCase() : <Icon name="sliders" />}
        {problem && <span aria-hidden="true" className="absolute top-0 right-0 size-2 rounded-full bg-wait-dot" />}
      </span>
      <span className="truncate text-[17px] leading-6">{name ?? m.nav_settings()}</span>
    </button>
  );
}

const tile = "-ml-1 grid size-6 shrink-0 place-items-center rounded-sm bg-primary text-small font-semibold text-on-primary shadow-[0_0_0_2px_var(--color-raised)] first:ml-0";

/** 右下角：开着的应用叠成一小摞，最多三个，后面一个加号；点开「连接」。 */
function Apps() {
  const servers = useMcp().data?.servers.filter((server) => server.enabled && !server.bot) ?? [];
  return (
    <button type="button" aria-label={m.nav_connect_apps()} onClick={() => openSettings("connect")} className="relative flex h-9.5 shrink-0 cursor-pointer items-center rounded-full bg-raised px-3.5 shadow-ring after:absolute after:-inset-1">
      {servers.slice(0, 3).map((server) => (
        <span key={server.name} className={tile}>
          {Array.from(server.name)[0]?.toUpperCase()}
        </span>
      ))}
      {!servers.length && (
        <span className={tile}>
          <Icon name="plug" className="size-3.5" />
        </span>
      )}
      <span className={tile}>
        <Icon name="plus" className="size-3.5" />
      </span>
    </button>
  );
}

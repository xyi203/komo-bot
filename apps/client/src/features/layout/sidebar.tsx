import type { BotRow } from "@komo/protocol";
import { useAllChats, useBots, useSessionSummary } from "@komo/api";
import { Link, useRouterState } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { openPalette } from "@/features/palette/store";
import { openSettings, useSettingsState } from "@/features/settings/store";
import { isSilentReply } from "@/lib/silent-reply";
import { readStored, writeStored } from "@/lib/storage";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { ownedBy } from "./bot-chat-list";
import { botKeyOf } from "./paths";
import { useSettingsProblem } from "./settings-problem";
import { botRowLink, onMainChat } from "./tree";

/*
 * 侧栏（docs/web.md §2）：只有默认 bot（大头像，点进它的主对话）、收件箱、事项和其余 bot。一个 bot 的任务、支线对话、定时、
 * 记忆都在它的资料页里（点对话顶上的名字），不在这里列。收起后剩一条只有图标和头像的窄栏；窄屏上它就是首页，铺满一屏。
 */

const COLLAPSED_KEY = "komo.sidebar.collapsed";

/** 侧栏收没收起，记在这个浏览器里。 */
export function useSidebarCollapsed(): [boolean, (collapsed: boolean) => void] {
  const [collapsed, setCollapsed] = useState(() => readStored(COLLAPSED_KEY, (raw) => (typeof raw === "boolean" ? raw : undefined), false));
  const set = (next: boolean) => {
    setCollapsed(next);
    writeStored(COLLAPSED_KEY, JSON.stringify(next));
  };
  return [collapsed, set];
}

/** 现在开着的是哪个 bot 的对话：主对话直接看地址，支线看它归谁，任务看是谁派的。 */
function useCurrentBot(pathname: string, bots: readonly BotRow[]): string | undefined {
  const session = pathname.startsWith("/sessions/") ? pathname.slice("/sessions/".length) : undefined;
  const direct = botKeyOf(pathname) ?? bots.find((bot) => onMainChat(pathname, bot.id, bot.session))?.id;
  const chats = useAllChats(!!session && !direct).data?.chats;
  const home = useSessionSummary(session, !!session && !direct).data?.home;
  if (direct || !session) return direct;
  const chat = chats?.find((row) => row.id === (home ?? session));
  return bots.find((bot) => bot.session === home || (chat && ownedBy(chat, bot)))?.id;
}

/** `full`：窄屏首页。`collapsed`：窄栏。 */
export function Sidebar({ full = false, collapsed = false, onCollapse }: { full?: boolean; collapsed?: boolean; onCollapse?: (collapsed: boolean) => void }) {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const { data } = useBots();
  const [creating, setCreating] = useState(false);
  const list = data?.bots ?? [];
  const main = list.find((bot) => bot.default) ?? list[0];
  const others = list.filter((bot) => bot !== main);
  const current = useCurrentBot(pathname, list);
  const waiting = data?.waiting_count ?? 0;
  const inbox = { active: pathname.startsWith("/activity"), label: waiting > 0 ? m.inbox_waiting({ count: waiting }) : undefined };
  const board = pathname.startsWith("/goals");
  const dialog = <NewBotDialog open={creating} onOpenChange={setCreating} />;

  if (collapsed) {
    return (
      <nav aria-label={m.nav_label()} className="flex min-h-0 flex-col items-center gap-1.5 bg-ground px-2 py-3">
        <IconButton name="sidebar" label={m.nav_sidebar_show()} onClick={() => onCollapse?.(false)} className="rail-logo size-9 hover:bg-hover" />
        {main && <RailBot bot={main} current={current === main.id} />}
        <RailLink to="/activity" icon="inbox" label={inbox.label ?? m.nav_activity()} active={inbox.active} count={waiting} />
        <RailLink to="/goals" icon="board" label={m.nav_goals()} active={board} />
        <div className="mt-1 flex min-h-0 flex-1 flex-col items-center gap-1.5 overflow-y-auto">
          {others.map((bot) => (
            <RailBot key={bot.id} bot={bot} current={current === bot.id} />
          ))}
        </div>
        <SettingsButton />
      </nav>
    );
  }

  return (
    <nav aria-label={m.nav_label()} className={cn("flex min-h-0 flex-col bg-ground px-3 pt-3 pb-3", full && "flex-1 px-4 pt-[max(0.75rem,env(safe-area-inset-top))] pb-[max(0.75rem,var(--safe-bottom))]")}>
      <div className="rail-logo flex h-10 shrink-0 items-center gap-1.5">
        {onCollapse && <IconButton name="sidebar" label={m.nav_sidebar_hide()} onClick={() => onCollapse(true)} className="size-9 hover:bg-hover" />}
        <span className="flex-1" />
        <IconButton name="search" label={m.nav_search()} title={`${m.nav_search()} (⌘K)`} onClick={openPalette} className="size-9 hover:bg-hover narrow:size-11" />
        <SettingsButton />
      </div>

      <div className="-mx-1 flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain px-1 pb-2">
        {main && <MainBot bot={main} current={current === main.id} />}
        <div className="mt-4 flex flex-col gap-1">
          <NavRow to="/activity" icon="inbox" label={m.nav_activity()} ariaLabel={inbox.label} active={inbox.active}>
            {waiting > 0 && <Count n={waiting} className="ml-auto" />}
          </NavRow>
          <NavRow to="/goals" icon="board" label={m.nav_goals()} active={board} />
        </div>
        <div className="mt-5 flex flex-col gap-1">
          {others.map((bot) => (
            <BotLink key={bot.id} bot={bot} current={current === bot.id} />
          ))}
          <button type="button" onClick={() => setCreating(true)} className={cn(row, "cursor-pointer text-left text-label text-faint")}>
            <span className="grid size-9 shrink-0 place-items-center rounded-full bg-raised">
              <Icon name="plus" />
            </span>
            {m.bots_new()}
          </button>
        </div>
      </div>
      {dialog}
    </nav>
  );
}

const row = "flex min-w-0 items-center gap-3 rounded-card px-2.5 py-2 text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active text-text hover:bg-active";

/** 琥珀色的数：界面上唯一的亮色，只给「等你」。 */
export function Count({ n, className }: { n: number; className?: string }) {
  return (
    <span aria-hidden="true" className={cn("grid h-5.5 min-w-5.5 shrink-0 place-items-center rounded-full bg-wait-dot px-1.5 text-small font-semibold text-on-wait tabular-nums", className)}>
      {n}
    </span>
  );
}

function NavRow({ to, icon, label, ariaLabel, active, children }: { to: "/activity" | "/goals"; icon: IconName; label: string; ariaLabel?: string; active: boolean; children?: ReactNode }) {
  return (
    <Link to={to} aria-label={ariaLabel} aria-current={active ? "page" : undefined} className={cn(row, "min-h-11 text-text", active && on)}>
      <span className="grid size-9 shrink-0 place-items-center">
        <Icon name={icon} className="size-5" />
      </span>
      <span className="truncate text-read leading-5">{label}</span>
      {children}
    </Link>
  );
}

/** bot 此刻的一句话：在等你、在跑时说状态，否则是最后一句。 */
const botLine = (bot: BotRow) => {
  if (needsOwner(bot.status) || bot.running) return statusLabel(bot.status);
  return isSilentReply(bot.last_message) ? m.reply_silent() : bot.last_message || statusLabel(bot.status);
};

/** 默认 bot：居中的大头像、名字、一句话，点进它的主对话。 */
function MainBot({ bot, current }: { bot: BotRow; current: boolean }) {
  return (
    <Link {...botRowLink(bot.id)} aria-current={current ? "page" : undefined} className={cn("mt-1 flex flex-col items-center rounded-dialog px-4 pt-5 pb-4 text-center text-text no-underline transition-colors hover:bg-hover", current && on)}>
      <span className="relative">
        <BotAvatar bot={bot} size="xl" />
        <StatusDot bot={bot} className="absolute right-0 bottom-1 size-3.5" />
      </span>
      <span className="mt-3 max-w-full truncate text-dialog-title font-semibold">{bot.name}</span>
      <span className="mt-0.5 line-clamp-2 max-w-full text-label leading-5 text-muted [overflow-wrap:anywhere]">{botLine(bot)}</span>
    </Link>
  );
}

function BotLink({ bot, current }: { bot: BotRow; current: boolean }) {
  return (
    <Link {...botRowLink(bot.id)} aria-current={current ? "page" : undefined} className={cn(row, current && on)}>
      <span className="relative shrink-0">
        <BotAvatar bot={bot} />
        <StatusDot bot={bot} className="absolute -right-0.5 -bottom-0.5" />
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5 text-text">{bot.name}</span>
        <span className="block truncate text-small text-muted">{botLine(bot)}</span>
      </span>
    </Link>
  );
}

const railItem = "relative grid size-12 shrink-0 place-items-center rounded-card text-text transition-colors hover:bg-hover";

function RailBot({ bot, current }: { bot: BotRow; current: boolean }) {
  const label = needsOwner(bot.status) || bot.running ? `${bot.name} · ${statusLabel(bot.status)}` : bot.name;
  return (
    <Link {...botRowLink(bot.id)} aria-label={label} title={label} aria-current={current ? "page" : undefined} className={cn(railItem, current && on)}>
      <BotAvatar bot={bot} />
      <StatusDot bot={bot} className="absolute right-1 bottom-1" />
    </Link>
  );
}

function RailLink({ to, icon, label, active, count = 0 }: { to: "/activity" | "/goals"; icon: IconName; label: string; active: boolean; count?: number }) {
  return (
    <Link to={to} aria-label={label} title={label} aria-current={active ? "page" : undefined} className={cn(railItem, active && on)}>
      <Icon name={icon} className="size-5" />
      {count > 0 && <Count n={count} className="absolute top-0.5 right-0 h-4.5 min-w-4.5 px-1 text-[11px]" />}
    </Link>
  );
}

function SettingsButton() {
  const { open } = useSettingsState();
  const { problem, label } = useSettingsProblem();
  return (
    <IconButton label={label} aria-pressed={open} onClick={() => openSettings()} className="relative size-9 hover:bg-hover narrow:size-11">
      <Icon name="sliders" />
      {problem && <span aria-hidden="true" className={cn("absolute top-1.5 right-1.5 size-2 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
    </IconButton>
  );
}

/** 头像角上的状态点：等你是亮琥珀，在跑是陶土橙呼吸，空闲不画。 */
export function StatusDot({ bot, className }: { bot: BotRow; className?: string }) {
  const waiting = needsOwner(bot.status);
  if (!waiting && !bot.running) return null;
  return (
    <span
      role="img"
      aria-label={statusLabel(bot.status)}
      className={cn("size-3 rounded-full shadow-[0_0_0_2.5px_var(--color-ground)]", waiting ? "bg-wait-dot" : "animate-breathe bg-accent", className)}
    />
  );
}

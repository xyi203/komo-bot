import type { BotRow } from "@komo/protocol";
import { useAllChats, useBots, useSessionSummary } from "@komo/api";
import * as HoverCard from "@radix-ui/react-hover-card";
import { Link, useRouterState } from "@tanstack/react-router";
import { useRef, useState } from "react";
import { Icon } from "@/components/icon";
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
import { botKeyOf } from "./paths";
import { useSettingsProblem } from "./settings-problem";
import { BotMenu } from "./bot-menu";
import { botRowLink, onMainChat, splitPinned } from "./tree";

/*
 * 侧栏（docs/web.md §2）：只有置顶的 bot（大头像，点进它的主对话）和其余 bot，右键能置顶和取消，顶上是收起、搜索、新建，底下是设置和连接应用。一个 bot 的任务、支线对话、定时、
 * 记忆都在它的资料页里（点对话顶上的名字），不在这里列。收起后剩一条只有图标和头像的窄栏；窄屏上换成 `drawer-sidebar.tsx`，垫在对话下面，从左边拉出来。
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
  return bots.find((bot) => bot.session === home || (chat && (chat.bot ? chat.bot === bot.id : bot.default)))?.id;
}

/** 左侧栏里要的 bot：置顶的、其余的、现在开着谁的对话。 */
export function useSidebarBots() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const list = useBots().data?.bots ?? [];
  return { ...splitPinned(list), current: useCurrentBot(pathname, list) };
}

/** 宽屏的侧栏。`collapsed`：窄栏。窄屏的在 `drawer-sidebar.tsx`。 */
export function Sidebar({ collapsed = false, onCollapse }: { collapsed?: boolean; onCollapse?: (collapsed: boolean) => void }) {
  const { pinned, others, current } = useSidebarBots();
  const [creating, setCreating] = useState(false);
  const dialog = <NewBotDialog open={creating} onOpenChange={setCreating} />;

  if (collapsed) {
    return (
      <nav aria-label={m.nav_label()} className="flex min-h-0 flex-col items-center gap-1.5 bg-ground px-2 py-3">
        <IconButton name="sidebar" label={m.nav_sidebar_show()} onClick={() => onCollapse?.(false)} className="rail-logo size-9 hover:bg-hover" />
        <div className="mt-1 flex min-h-0 flex-1 flex-col items-center gap-1.5 overflow-y-auto">
          {[...pinned, ...others].map((bot) => (
            <RailBot key={bot.id} bot={bot} current={current === bot.id} />
          ))}
          <IconButton name="plus" label={m.bots_new()} onClick={() => setCreating(true)} className="mt-1 size-9 bg-raised hover:bg-hover" />
        </div>
        <SettingsButton />
        {dialog}
      </nav>
    );
  }

  return (
    <nav aria-label={m.nav_label()} className="flex min-h-0 min-w-0 flex-col bg-ground px-3 pt-3 pb-3">
      {/* 靠右排：macOS 桌面壳的红绿灯在同一行左边 */}
      <div className="flex h-10 shrink-0 items-center justify-end gap-1.5">
        {onCollapse && <IconButton name="sidebar" label={m.nav_sidebar_hide()} onClick={() => onCollapse(true)} className="size-9 hover:bg-hover" />}
        <IconButton name="search" label={m.nav_search()} title={`${m.nav_search()} (⌘K)`} onClick={openPalette} className={round} />
        <IconButton name="plus" label={m.bots_new()} onClick={() => setCreating(true)} className={round} />
      </div>

      <div className="-mx-1 flex min-h-0 flex-1 flex-col overflow-y-auto overscroll-contain px-1 pb-2">
        {pinned.length > 0 && (
          <div className="mt-5 flex shrink-0 flex-wrap justify-center gap-y-1">
            {pinned.map((bot) => (
              <PinnedBot key={bot.id} bot={bot} current={current === bot.id} alone={pinned.length === 1} />
            ))}
          </div>
        )}
        <div className="mt-5 flex flex-col gap-1">
          {others.map((bot) => (
            <BotLink key={bot.id} bot={bot} current={current === bot.id} />
          ))}
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-2 pt-2">
        <SettingsButton />
        <button type="button" onClick={() => openSettings("connect")} className="h-10 min-w-0 flex-1 cursor-pointer truncate rounded-full bg-card px-4 text-label font-medium text-text shadow-ring transition-colors hover:bg-hover-on-white">
          {m.nav_connect_apps()}
        </button>
      </div>
      {dialog}
    </nav>
  );
}

/** 圆底的图标按钮。 */
const round = "size-10 bg-card text-text shadow-ring hover:bg-hover-on-white";
const row = "flex min-w-0 items-center gap-3 rounded-card px-2.5 py-2 text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active text-text hover:bg-active";

/** bot 此刻的一句话：在等你、在跑时说状态，否则是最后一句。 */
const botLine = (bot: BotRow) => {
  if (needsOwner(bot.status) || bot.running) return statusLabel(bot.status);
  return isSilentReply(bot.last_message) ? m.reply_silent() : bot.last_message || statusLabel(bot.status);
};

/**
 * 置顶的 bot：居中的一张小卡，大头像、名字，点进它的主对话，一行最多三张。在等你、在跑看头像角上的点；
 * 卡上放不下的那句话（普通一行的第二行），鼠标停上去或键盘走到时浮在右边。
 */
function PinnedBot({ bot, current, alone }: { bot: BotRow; current: boolean; alone: boolean }) {
  const [open, setOpen] = useState(false);
  // 按下（点进去、开菜单）就收起，鼠标离开前不再浮出来，免得盖住对话和菜单
  const pressed = useRef(false);
  const line = botLine(bot);
  return (
    <HoverCard.Root open={open} onOpenChange={(next) => setOpen(next && !pressed.current)} openDelay={250} closeDelay={80}>
      <BotMenu bot={bot}>
        <HoverCard.Trigger asChild>
          <Link
            {...botRowLink(bot.id)}
            aria-description={line}
            aria-current={current ? "page" : undefined}
            onPointerDown={() => {
              pressed.current = true;
              setOpen(false);
            }}
            onPointerLeave={() => {
              pressed.current = false;
            }}
            className={cn("flex min-w-0 flex-col items-center rounded-dialog px-2 pt-3 pb-2.5 text-center text-text no-underline transition-colors hover:bg-hover", alone ? "w-28" : "w-1/3", current && on)}
          >
            <span className="relative">
              <BotAvatar bot={bot} size="lg" className={alone ? "size-16" : "size-14"} />
              <StatusDot bot={bot} className="absolute right-0 bottom-0.5 size-3.5" />
            </span>
            <span className="mt-2 max-w-full truncate text-body leading-5">{bot.name}</span>
          </Link>
        </HoverCard.Trigger>
      </BotMenu>
      <HoverCard.Portal>
        <HoverCard.Content side="right" align="start" sideOffset={8} collisionPadding={8} className="pointer-events-none z-30 w-65 rounded-card bg-card px-3 py-2.5 shadow-[0_0_0_1px_var(--color-ring-strong),0_8px_24px_rgb(0_0_0/0.12)]">
          <span className="flex items-center gap-2">
            <BotAvatar bot={bot} size="sm" className="size-4.5" />
            <span className="min-w-0 truncate text-label font-medium text-text">{bot.name}</span>
          </span>
          <span className="mt-1 line-clamp-2 text-label leading-5 text-muted">{line}</span>
        </HoverCard.Content>
      </HoverCard.Portal>
    </HoverCard.Root>
  );
}

function BotLink({ bot, current }: { bot: BotRow; current: boolean }) {
  return (
    <BotMenu bot={bot}>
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
    </BotMenu>
  );
}

const railItem = "relative grid size-12 shrink-0 place-items-center rounded-card text-text transition-colors hover:bg-hover";

function RailBot({ bot, current }: { bot: BotRow; current: boolean }) {
  const label = needsOwner(bot.status) || bot.running ? `${bot.name} · ${statusLabel(bot.status)}` : bot.name;
  return (
    <BotMenu bot={bot}>
      <Link {...botRowLink(bot.id)} aria-label={label} title={label} aria-current={current ? "page" : undefined} className={cn(railItem, current && on)}>
        <BotAvatar bot={bot} />
        <StatusDot bot={bot} className="absolute right-1 bottom-1" />
      </Link>
    </BotMenu>
  );
}

function SettingsButton() {
  const { open } = useSettingsState();
  const { problem, label } = useSettingsProblem();
  return (
    <IconButton label={label} aria-pressed={open} onClick={() => openSettings()} className={cn(round, "relative")}>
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

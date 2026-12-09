import type { BotRow } from "@komo/protocol";
import { useBots } from "@komo/api";
import { Link, useRouterState } from "@tanstack/react-router";
import { type ComponentProps, type ReactNode, useState } from "react";
import { Icon, type IconName } from "@/components/icon";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { openPalette } from "@/features/palette/store";
import { openSettings, useSettingsState } from "@/features/settings/store";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { botKeyOf, isAutomationsPath } from "./paths";
import { useSettingsProblem } from "./settings-problem";

const item =
  "relative flex h-9 w-full cursor-pointer items-center gap-2.5 rounded-full px-3 text-left text-body text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active font-medium text-text";

/**
 * 侧栏（宽屏，260 宽）：参考 Grok 的单条侧栏，取代原来的 64 图标栏 + 264 bot 列。
 * 自上而下：标志、搜索（⌘K）、Bots（每个 bot 一行，带状态点；加号新建）、定时与目标两个入口，最底下设置。
 */
export function Sidebar() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const bots = useBots();
  const current = botKeyOf(pathname);
  const settingsOpen = useSettingsState().open;
  const { problem, label } = useSettingsProblem();
  const [creating, setCreating] = useState(false);
  return (
    <nav aria-label={m.nav_label()} className="flex min-h-0 flex-col bg-ground px-3 pt-3 pb-3">
      <div className="rail-logo flex h-9 items-center gap-2 px-2">
        <svg viewBox="0 0 28 28" aria-hidden="true" className="size-6 shrink-0">
          <circle cx="11" cy="12" r="8" className="fill-accent" />
          <circle cx="20.5" cy="18.5" r="4.5" className="fill-accent" fillOpacity="0.55" />
          <circle cx="20" cy="7" r="2.5" className="fill-accent" fillOpacity="0.3" />
        </svg>
        <span className="text-section-title font-semibold tracking-tight">komo</span>
      </div>
      <button
        type="button"
        onClick={openPalette}
        className="mt-3 flex h-9 w-full cursor-pointer items-center gap-2.5 rounded-full bg-surface px-3 text-body text-faint shadow-[0_0_0_1px_var(--color-border)] transition-colors hover:text-text"
      >
        <Icon name="search" className="size-4" />
        <span className="flex-1 text-left">{m.nav_search()}</span>
        <kbd className="font-sans text-small text-faint">⌘K</kbd>
      </button>

      <div className="mt-5 flex items-center justify-between px-3 pb-1 text-small font-medium text-faint">
        <span>{m.nav_bots()}</span>
        <button
          type="button"
          aria-label={m.bots_new()}
          title={m.bots_new()}
          onClick={() => setCreating(true)}
          className="-mr-1.5 grid size-6 cursor-pointer place-items-center rounded-full text-faint transition-colors hover:bg-hover hover:text-text"
        >
          <Icon name="plus" className="size-3.5" />
        </button>
      </div>
      <div className="flex min-h-0 flex-col gap-0.5 overflow-y-auto">
        {(bots.data?.bots ?? []).map((bot) => (
          <BotItem key={bot.id} bot={bot} current={current === bot.id} />
        ))}
      </div>

      <div className="mt-4 flex flex-col gap-0.5">
        <NavLink to="/automations" icon="clock" label={m.nav_automations()} active={isAutomationsPath(pathname)} />
        <NavLink to="/goals" icon="target" label={m.nav_goals()} active={pathname.startsWith("/goals") || pathname.startsWith("/matters")} />
      </div>

      <div className="mt-auto pt-3">
        <button type="button" aria-label={label} title={label} aria-pressed={settingsOpen} onClick={() => openSettings()} className={cn(item, settingsOpen && on)}>
          <Icon name="gear" className="size-4.5" />
          <span>{m.nav_settings()}</span>
          {problem && <span aria-hidden="true" className={cn("ml-auto size-2 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
        </button>
      </div>
      <NewBotDialog open={creating} onOpenChange={setCreating} />
    </nav>
  );
}

function NavLink({ to, icon, label, active, children }: { to: ComponentProps<typeof Link>["to"]; icon: IconName; label: string; active: boolean; children?: ReactNode }) {
  return (
    <Link to={to} aria-current={active ? "page" : undefined} className={cn(item, active && on)}>
      <Icon name={icon} className="size-4.5" />
      <span className="truncate">{label}</span>
      {children}
    </Link>
  );
}

function BotItem({ bot, current }: { bot: BotRow; current: boolean }) {
  const status = statusLabel(bot.status);
  const waiting = needsOwner(bot.status);
  return (
    <Link to="/bots/$id" params={{ id: bot.id }} aria-current={current ? "page" : undefined} title={status} className={cn(item, current && on)}>
      <span className="grid size-4.5 shrink-0 place-items-center">
        {waiting ? (
          <span role="img" aria-label={status} className="size-2 rounded-full border-2 border-wait-dot" />
        ) : bot.running ? (
          <span role="img" aria-label={status} className="size-2 animate-breathe rounded-full bg-accent" />
        ) : (
          <span role="img" aria-label={status} className="size-1.5 rounded-full bg-control" />
        )}
      </span>
      <span className="truncate">{bot.name}</span>
      {waiting && <span className="ml-auto text-small font-medium text-pill-wait-ink">{status}</span>}
    </Link>
  );
}

import type { BotRow, TaskSummary } from "@komo/protocol";
import { useBotActivity, useBots, useMatterList } from "@komo/api";
import { Link, useNavigate, useRouterState } from "@tanstack/react-router";
import { type ComponentProps, type ReactNode, useState } from "react";
import { Icon, type IconName } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { useSessionActions } from "@/features/sessions/session-actions";
import { ChatMark, WorkerMark, workerPreview, workerTitle, workerTone } from "@/features/sessions/worker";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { isTracked } from "@/features/goals/model";
import { openPalette } from "@/features/palette/store";
import { openSettings, useSettingsState } from "@/features/settings/store";
import { formatChatTime } from "@/lib/format";
import { readStored, writeStored } from "@/lib/storage";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { ArchivedChats, NewChatRow, SideChatRows, useNewChat, useSideChats } from "./bot-chat-list";
import { botKeyOf, isAutomationsPath } from "./paths";
import { useSettingsProblem } from "./settings-problem";

const item =
  "relative flex h-9 w-full cursor-pointer items-center gap-2.5 rounded-full px-3 text-left text-body text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active font-medium text-text";
const chatRow = "flex min-w-0 cursor-pointer items-center gap-2 rounded-inner px-2.5 py-1.5 text-label leading-5 text-muted no-underline transition-colors hover:bg-hover hover:text-text";

/** 进侧栏的 worker：用户派的任务会话；主动看看、watchdog 与定时会话不进（docs/redesign-product.md §5）。 */
const HIDDEN_TITLES = new Set(["主动看看", "watchdog"]);
export function visibleWorkers(workers: readonly TaskSummary[]): TaskSummary[] {
  return workers.filter((worker) => worker.source === "dispatched" && !HIDDEN_TITLES.has(worker.title.trim()));
}

/**
 * 侧栏（宽屏，260 宽；docs/redesign-product.md §4.1）：标志、搜索（⌘K）、bot 与对话树，最底下定时总表与设置。
 * 只有一个 bot 时不画 bot 这一层，直接平铺它的对话与 worker；多个 bot 时一行一个 bot，点小箭头展开。
 */
/**
 * 左侧栏；`full` 是手机上「对话」标签铺满一屏的样子：定时与设置已在底部标签里，这里不再列。
 * 宽屏时标志那一行右边是收起按钮（`onCollapse`）；收起后外壳在左上角放一个展开按钮（`SidebarExpand`）。
 */
export function Sidebar({ full = false, onCollapse }: { full?: boolean; onCollapse?: () => void }) {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const bots = useBots();
  const list = bots.data?.bots ?? [];
  const settingsOpen = useSettingsState().open;
  const { problem, label } = useSettingsProblem();
  const [creating, setCreating] = useState(false);
  const single = list.length === 1 ? list[0] : undefined;
  return (
    <nav aria-label={m.nav_label()} className={cn("flex min-h-0 flex-col bg-ground px-3 pt-3 pb-3", full && "flex-1 pt-[max(0.75rem,env(safe-area-inset-top))]")}>
      <div className="rail-logo flex h-9 items-center gap-2 px-2">
        <svg viewBox="0 0 28 28" aria-hidden="true" className="size-6 shrink-0">
          <circle cx="11" cy="12" r="8" className="fill-accent" />
          <circle cx="20.5" cy="18.5" r="4.5" className="fill-accent" fillOpacity="0.55" />
          <circle cx="20" cy="7" r="2.5" className="fill-accent" fillOpacity="0.3" />
        </svg>
        <span className="text-section-title font-semibold tracking-tight">komo</span>
        {onCollapse && (
          <button type="button" aria-label={m.nav_sidebar_hide()} title={m.nav_sidebar_hide()} onClick={onCollapse} className={cn(toggle, "-mr-1 ml-auto")}>
            <Icon name="sidebar" className="size-4" />
          </button>
        )}
        {full && (
          <button type="button" aria-label={label} title={label} aria-pressed={settingsOpen} onClick={() => openSettings()} className={cn(toggle, "relative ml-auto size-11")}>
            <Icon name="gear" />
            {problem && <span aria-hidden="true" className={cn("absolute top-2 right-2 size-2 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
          </button>
        )}
      </div>
      <button
        type="button"
        onClick={openPalette}
        className="mt-3 flex h-9 w-full shrink-0 cursor-pointer items-center gap-2.5 rounded-full bg-surface px-3 text-body text-faint shadow-[0_0_0_1px_var(--color-border)] transition-colors hover:text-text"
      >
        <Icon name="search" className="size-4" />
        <span className="flex-1 text-left">{m.nav_search()}</span>
        <kbd className="font-sans text-small text-faint narrow:hidden">⌘K</kbd>
      </button>

      {!full && <Destinations waiting={bots.data?.waiting_count ?? 0} pathname={pathname} />}
      <div className="mt-4 flex items-center justify-between px-3 pb-1 text-small font-medium text-faint">
        <span>{single ? m.sidebar_chats() : m.nav_bots()}</span>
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
      <div className="-mx-1 flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-1">
        {single ? <BotChats bot={single} pathname={pathname} flat /> : list.map((bot) => <BotItem key={bot.id} bot={bot} pathname={pathname} />)}
      </div>

      <div className={cn("flex flex-col gap-0.5 pt-3", full && "hidden")}>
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

const toggle = "grid size-8 shrink-0 cursor-pointer place-items-center rounded-full text-muted transition-colors hover:bg-hover hover:text-text";

/** 侧栏收起时左上角的展开按钮（位置在 styles.css 的 `.sidebar-expand`）。 */
export function SidebarExpand({ onExpand }: { onExpand: () => void }) {
  return (
    <button type="button" aria-label={m.nav_sidebar_show()} title={m.nav_sidebar_show()} onClick={onExpand} className={cn(toggle, "sidebar-expand fixed z-30")}>
      <Icon name="sidebar" className="size-4" />
    </button>
  );
}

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

function Destinations({ waiting, pathname }: { waiting: number; pathname: string }) {
  const tracked = useMatterList().data?.matters.filter(isTracked).length ?? 0;
  return (
    <div className="mt-3 flex flex-col gap-0.5">
      <NavLink to="/activity" icon="inbox" label={m.nav_activity()} ariaLabel={waiting > 0 ? m.activity_waiting({ count: waiting }) : undefined} active={pathname.startsWith("/activity")}>
        {waiting > 0 && <span aria-hidden="true" className="ml-auto rounded-full bg-wait-dot px-1.5 text-small font-semibold text-white tabular-nums">{waiting}</span>}
      </NavLink>
      <NavLink to="/goals" icon="list" label={m.nav_goals()} active={pathname.startsWith("/goals")}>
        {tracked > 0 && <span className="ml-auto text-small tabular-nums">{tracked}</span>}
      </NavLink>
      <NavLink to="/automations" icon="clock" label={m.nav_automations()} active={isAutomationsPath(pathname)} />
    </div>
  );
}

function NavLink({ to, icon, label, ariaLabel, active, children }: { to: ComponentProps<typeof Link>["to"]; icon: IconName; label: string; ariaLabel?: string; active: boolean; children?: ReactNode }) {
  return (
    <Link to={to} aria-label={ariaLabel} aria-current={active ? "page" : undefined} className={cn(item, active && on)}>
      <Icon name={icon} className="size-4.5" />
      <span className="truncate">{label}</span>
      {children}
    </Link>
  );
}

/** 一个 bot 的状态点：等你是黄圈，在跑是陶土橙（在场），空闲不画。 */
export function StatusDot({ bot, className }: { bot: BotRow; className?: string }) {
  const status = statusLabel(bot.status);
  if (needsOwner(bot.status)) return <span role="img" aria-label={status} className={cn("size-2.5 rounded-full border-2 border-wait-dot bg-surface", className)} />;
  if (bot.running) return <span role="img" aria-label={status} className={cn("size-2.5 animate-breathe rounded-full bg-accent shadow-[0_0_0_2px_var(--color-ground)]", className)} />;
  return null;
}

/** 多个 bot 时的一行：头像（右下角状态点）、名字、时间、最后一句；小箭头展开最近对话与在跑的 worker。 */
function BotItem({ bot, pathname }: { bot: BotRow; pathname: string }) {
  const sides = useSideChats(bot);
  const inSide = sides.some((chat) => pathname === `/sessions/${chat.id}`);
  const current = botKeyOf(pathname) === bot.id;
  const [toggled, setOpen] = useState<boolean | null>(null);
  const open = toggled ?? (current || inSide);
  const newChat = useNewChat(bot, sides);
  return (
    <div>
      <div className={cn("group relative flex items-center rounded-inner transition-colors hover:bg-hover", current && !open && "bg-active")}>
        <Link
          to="/bots/$id"
          params={{ id: bot.id }}
          aria-current={current ? "page" : undefined}
          className="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2.5 py-2 pr-1 pl-2 text-text no-underline"
        >
          <span className="relative row-span-2">
            <BotAvatar bot={bot} />
            <StatusDot bot={bot} className="absolute -right-0.5 -bottom-0.5" />
          </span>
          <span className="truncate text-body font-medium">{bot.name}</span>
          <span className="text-small text-faint tabular-nums">{bot.last_message ? formatChatTime(bot.last_message_at) : ""}</span>
          <span className="col-span-2 truncate text-small text-faint">{bot.last_message || statusLabel(bot.status)}</span>
        </Link>
        <button
          type="button"
          aria-label={m.chat_new_for({ name: bot.name })}
          title={m.chat_new_for({ name: bot.name })}
          disabled={newChat.busy}
          onClick={() => void newChat.start()}
          className="grid size-6 shrink-0 cursor-pointer place-items-center self-start mt-2 rounded-full text-faint opacity-0 transition-opacity group-hover:opacity-100 hover:bg-active hover:text-text focus-visible:opacity-100 [@media(hover:none)]:opacity-100"
        >
          <Icon name="plus" className="size-3.5" />
        </button>
        <button
          type="button"
          aria-expanded={open}
          aria-label={open ? m.sidebar_collapse({ name: bot.name }) : m.sidebar_expand({ name: bot.name })}
          title={open ? m.sidebar_collapse({ name: bot.name }) : m.sidebar_expand({ name: bot.name })}
          onClick={() => setOpen(!open)}
          className="mr-1 grid size-6 shrink-0 cursor-pointer place-items-center self-start mt-2 rounded-full text-faint hover:bg-active hover:text-text"
        >
          <Icon name="right" className={cn("size-3.5 transition-transform", open && "rotate-90")} />
        </button>
      </div>
      {open && (
        <div className="ml-5 border-l border-control pl-2">
          <BotChats bot={bot} pathname={pathname} />
        </div>
      )}
    </div>
  );
}

/**
 * 一个 bot 的对话与 worker（DESIGN.md「对话与 worker」）：先列对话——主对话、「新对话」、支线对话——每段对话下面缩进挂着
 * 它派出的 worker（`dispatched_by`）；派它的会话不在这里（别的 worker 派的、已归档的对话派的）的 worker 在最后单独一组「worker」。
 * 最底下折起来的已归档。`flat` 是只有一个 bot 时的平铺。
 */
function BotChats({ bot, pathname, flat }: { bot: BotRow; pathname: string; flat?: boolean }) {
  const activity = useBotActivity(bot.id);
  const sides = useSideChats(bot);
  const workers = visibleWorkers(activity.data?.workers ?? []);
  const chatIds = new Set([bot.session, ...sides.map((chat) => chat.id)]);
  const under = (session: string) => <WorkerBranch bot={bot} workers={workers.filter((worker) => worker.dispatched_by === session)} pathname={pathname} />;
  const loose = workers.filter((worker) => !worker.dispatched_by || !chatIds.has(worker.dispatched_by));
  const mainCurrent = pathname === `/bots/${bot.id}` || pathname === `/sessions/${bot.session}`;
  return (
    <div className="flex flex-col gap-0.5 py-0.5">
      {flat ? (
        <Link
          to="/bots/$id"
          params={{ id: bot.id }}
          aria-current={mainCurrent ? "page" : undefined}
          className={cn(
            "grid min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2.5 rounded-inner py-2 pr-2.5 pl-2 text-text no-underline transition-colors hover:bg-hover",
            mainCurrent && "bg-active",
          )}
        >
          <span className="relative row-span-2">
            <BotAvatar bot={bot} />
            <StatusDot bot={bot} className="absolute -right-0.5 -bottom-0.5" />
          </span>
          <span className="truncate text-body font-medium">{bot.name}</span>
          <span className="text-small text-faint tabular-nums">{bot.last_message ? formatChatTime(bot.last_message_at) : ""}</span>
          <span className="col-span-2 truncate text-small text-faint">{bot.last_message || statusLabel(bot.status)}</span>
        </Link>
      ) : (
        <Link to="/bots/$id" params={{ id: bot.id }} aria-current={mainCurrent ? "page" : undefined} className={cn(chatRow, mainCurrent && "bg-active text-text")}>
          <ChatMark running={bot.running} />
          <span className="min-w-0 flex-1 truncate">{m.sidebar_main_chat()}</span>
        </Link>
      )}
      {under(bot.session)}
      <NewChatRow bot={bot} sides={sides} />
      <SideChatRows bot={bot} sides={sides} pathname={pathname} below={(chat) => under(chat.id)} />
      {loose.length > 0 && (
        <>
          <div className="flex items-center gap-2 px-2.5 pt-2 pb-0.5 text-small text-faint">{m.sidebar_workers()}</div>
          <WorkerBranch bot={bot} workers={loose} pathname={pathname} />
        </>
      )}
      <ArchivedChats
        bot={bot}
        pathname={pathname}
        workerRow={(worker) => <WorkerRow key={worker.session} bot={bot} worker={worker} archived current={pathname === `/sessions/${worker.session}`} />}
      />
    </div>
  );
}

/** 挂在一段对话下面的 worker：缩进，左边一条细线对着对话图标的中线。 */
function WorkerBranch({ bot, workers, pathname }: { bot: BotRow; workers: readonly TaskSummary[]; pathname: string }) {
  const [expanded, setExpanded] = useState<boolean | null>(null);
  if (!workers.length) return null;
  const finished = workers.filter((w) => (w.state === "returned" || w.state === "idle") && workerTone(w.state, w.outcome) === "done");
  const active = workers.filter((w) => !finished.includes(w));
  const current = (w: TaskSummary) => pathname === "/sessions/" + w.session;
  const row = (w: TaskSummary) => <WorkerRow key={w.session} bot={bot} worker={w} current={current(w)} />;
  const open = expanded ?? finished.some(current);
  return (
    <div role="group" aria-label={m.sidebar_workers()} className="ml-[17px] flex flex-col gap-0.5 border-l border-control pl-1.5">
      {active.map(row)}
      {finished.length > 0 && (
        <button type="button" aria-expanded={open} onClick={() => setExpanded(!open)} className={cn(chatRow, "text-small narrow:min-h-10")}>
          <Icon name="right" className={cn("size-3.5", open && "rotate-90")} />
          {m.activity_done({ count: finished.length })}
        </button>
      )}
      {open && finished.map(row)}
    </div>
  );
}

function WorkerRow({ bot, worker, current, archived = false }: { bot: BotRow; worker: TaskSummary; current: boolean; archived?: boolean }) {
  const navigate = useNavigate();
  const [menu, setMenu] = useState(false);
  const when = worker.ended_at ?? worker.started_at;
  const tone = archived ? undefined : workerTone(worker.state, worker.outcome);
  const preview = workerPreview(worker.last_message);
  const title = workerTitle(worker.title, worker.handle);
  // 正开着它时归档 / 删除了：回派它的那段对话，没有就回 bot
  const actions = useSessionActions({ id: worker.session, title, worker: true, archived, running: worker.state === "running" }, () => {
    if (!current) return;
    if (worker.dispatched_by) void navigate({ to: "/sessions/$sessionId", params: { sessionId: worker.dispatched_by } });
    else void navigate({ to: "/bots/$id", params: { id: bot.id } });
  });
  return (
    <div
      className="group/worker relative"
      onContextMenu={(event) => {
        event.preventDefault();
        setMenu(true);
      }}
    >
      <Link
        to="/sessions/$sessionId"
        params={{ sessionId: worker.session }}
        aria-current={current ? "page" : undefined}
        className={cn(chatRow, "items-start [@media(hover:none)]:pr-8", archived && "text-faint", current && "bg-active text-text")}
      >
        <WorkerMark tone={tone} className={cn("mt-0.5", archived && "text-faint")} />
        <span className="min-w-0 flex-1">
          <span className="block truncate">{title}</span>
          {preview && <span className="block truncate text-small leading-4.5 text-faint">{preview}</span>}
        </span>
        <span className="shrink-0 text-small text-faint tabular-nums narrow:hidden group-focus-within/worker:invisible group-hover/worker:invisible">{formatChatTime(when)}</span>
      </Link>
      <DropdownMenu open={menu} onOpenChange={setMenu}>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            aria-label={m.worker_menu({ title })}
            title={m.worker_menu({ title })}
            className="absolute top-1.5 right-1 grid size-6 cursor-pointer place-items-center rounded-full text-faint opacity-0 transition-opacity group-hover/worker:opacity-100 hover:bg-active hover:text-text focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100"
          >
            <Icon name="more" className="size-3.5" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          {actions.items}
        </DropdownMenuContent>
      </DropdownMenu>
      {actions.dialog}
    </div>
  );
}

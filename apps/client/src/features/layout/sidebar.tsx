import type { BotRow, TaskSummary } from "@komo/protocol";
import { useAllChats, useBotActivity, useBots, useSessionSummary } from "@komo/api";
import { Link, useNavigate, useRouterState } from "@tanstack/react-router";
import { type ComponentProps, type ReactNode, useState } from "react";
import { Icon, type IconName } from "@/components/icon";
import { Logo } from "@/components/logo";
import { IconButton } from "@/components/ui/icon-button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { readLastChats, resumeChat } from "@/features/bots/last-chat";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { useSessionActions } from "@/features/sessions/session-actions";
import { ChatMark, WorkerMark, workerPreview, workerTitle, workerTone } from "@/features/sessions/worker";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { openPalette } from "@/features/palette/store";
import { openSettings, useSettingsState } from "@/features/settings/store";
import { formatChatTime } from "@/lib/format";
import { readStored, writeStored } from "@/lib/storage";
import { cn } from "@/lib/utils";
import { isSilentReply } from "@/lib/silent-reply";
import { m } from "@/paraglide/messages.js";
import { ArchivedChats, ownedBy, SideChatRows, useNewChat, useSideChats } from "./bot-chat-list";
import { botTree, visibleWorkers } from "./tree";
import { expandId, useExpanded } from "./expand-memory";
import { botKeyOf, isAutomationsPath } from "./paths";
import { useSettingsProblem } from "./settings-problem";

const item =
  "relative flex h-9 w-full cursor-pointer items-center gap-2.5 rounded-full px-3 text-left text-body text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active font-medium text-text";
const chatRow = "flex min-w-0 cursor-pointer items-center gap-2 rounded-inner px-2.5 py-1.5 text-label leading-5 text-muted no-underline transition-colors hover:bg-hover hover:text-text";

export { visibleWorkers };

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
        <Logo className="size-6" />
        <span className="text-section-title font-semibold tracking-tight">komo</span>
        {onCollapse && (
          <IconButton name="sidebar" label={m.nav_sidebar_hide()} onClick={onCollapse} className={cn(toggle, "-mr-1 ml-auto")} />
        )}
        {full && (
          <IconButton label={label} aria-pressed={settingsOpen} onClick={() => openSettings()} className={cn(toggle, "relative ml-auto size-11")}>
            <Icon name="gear" />
            {problem && <span aria-hidden="true" className={cn("absolute top-2 right-2 size-2 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
          </IconButton>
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
        <IconButton name="plus" size="sm" label={m.bots_new()} onClick={() => setCreating(true)} className="-mr-1.5 size-6 rounded-full text-faint hover:bg-hover" />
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

// 侧栏在灰底上，悬停用 hover 而不是 IconButton 默认的 hover-on-white
const toggle = "hover:bg-hover";

/** 侧栏收起时左上角的展开按钮（位置在 styles.css 的 `.sidebar-expand`）。 */
export function SidebarExpand({ onExpand }: { onExpand: () => void }) {
  return (
    <IconButton name="sidebar" label={m.nav_sidebar_show()} onClick={onExpand} className={cn(toggle, "sidebar-expand fixed z-30 narrow:fixed")} />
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
  return (
    <div className="mt-3 flex flex-col gap-0.5">
      <NavLink to="/activity" icon="inbox" label={m.nav_activity()} ariaLabel={waiting > 0 ? m.activity_waiting({ count: waiting }) : undefined} active={pathname.startsWith("/activity") || pathname.startsWith("/goals")}>
        {waiting > 0 && <span aria-hidden="true" className="ml-auto rounded-full bg-wait-dot px-1.5 text-small font-semibold text-white tabular-nums">{waiting}</span>}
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

/** 多个 bot 时的一行（点它回到这个 bot 上次开着的对话，`last-chat.ts`）：头像（右下角状态点）、名字、时间、最后一句；「+」新建对话（展开时常显），小箭头展开它的对话与 worker。 */
function BotItem({ bot, pathname }: { bot: BotRow; pathname: string }) {
  // 折起时行上只用 bot 行自己的字段，不取它的对话列表；开着的是不是它的支线，用不分 bot 的那一份对话（各 bot 共用一个请求，
  // 对话页也在用），只在开着某段会话、或要回到它上次那段支线时取
  const onSession = pathname.startsWith("/sessions/");
  const last = readLastChats();
  const every = useAllChats(onSession || !!last[bot.id]).data?.chats;
  const inSide = onSession && !!every?.some((chat) => pathname === `/sessions/${chat.id}` && !chat.main && ownedBy(chat, bot));
  const current = botKeyOf(pathname) === bot.id;
  // 开着的是不是它派出的 worker：看这段会话是谁派的（摘要里的 home），派它的是这个 bot 的主对话或支线就算
  const parent = useSessionSummary(onSession ? pathname.slice("/sessions/".length) : undefined, onSession && !current && !inSide).data?.home;
  const inWorker = !!parent && (parent === bot.session || !!every?.some((chat) => chat.id === parent && ownedBy(chat, bot)));
  // 展开 / 收起由用户决定（记在 localStorage，按 bot id）；路由落在它下面只会让它展开，不会让它收起（expand-memory.ts）
  const [open, setOpen] = useExpanded(expandId("bot", bot.id), current || inSide || inWorker ? pathname : null);
  const newChat = useNewChat(bot);
  const resume = resumeChat(bot.id, last, every, pathname);
  return (
    <div>
      <div className={cn("group relative flex items-center rounded-inner transition-colors hover:bg-hover", current && !open && "bg-active")}>
        <Link
          {...(resume ? { to: "/sessions/$sessionId", params: { sessionId: resume } } : { to: "/bots/$id", params: { id: bot.id } })}
          aria-current={current ? "page" : undefined}
          className="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2.5 py-2 pr-1 pl-2 text-text no-underline"
        >
          <span className="relative row-span-2">
            <BotAvatar bot={bot} />
            <StatusDot bot={bot} className="absolute -right-0.5 -bottom-0.5" />
          </span>
          <span className="truncate text-body font-medium">{bot.name}</span>
          <span className="text-small text-faint tabular-nums">{bot.last_message ? formatChatTime(bot.last_message_at) : ""}</span>
          <span className="col-span-2 truncate text-small text-faint">{isSilentReply(bot.last_message) ? m.reply_silent() : bot.last_message || statusLabel(bot.status)}</span>
        </Link>
        <IconButton
          name="plus"
          size="sm"
          label={m.chat_new_for({ name: bot.name })}
          disabled={newChat.busy}
          onClick={() => void newChat.start()}
          className={cn(
            "mt-2 size-6 self-start rounded-full text-faint opacity-0 transition-opacity group-hover:opacity-100 hover:bg-active focus-visible:opacity-100 [@media(hover:none)]:opacity-100",
            open && "opacity-100",
          )}
        />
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
        <div className={guide}>
          <BotChats bot={bot} pathname={pathname} />
        </div>
      )}
    </div>
  );
}

/**
 * 一个 bot 展开后的那一层（DESIGN.md「对话与 worker」；分组规则在 `tree.ts`）：全部平铺在同一缩进——主对话、它派出的 worker、
 * 支线对话各自跟着它派出的 worker、派它的会话不在这里的 worker（前面一行小字「后台任务」），最底下两个折叠组「已完成的后台任务 · n」
 * 与「已归档（n）」。worker 用 git-fork 图标、字色比对话浅一档表示派生，不再缩一层、不再画第二条竖线。新对话在 bot 行右侧的「+」。
 * `flat` 是只有一个 bot 时：bot 行就是主对话，下面同样一条引导线。
 */
function BotChats({ bot, pathname, flat }: { bot: BotRow; pathname: string; flat?: boolean }) {
  const activity = useBotActivity(bot.id);
  const sides = useSideChats(bot);
  const tree = botTree(visibleWorkers(activity.data?.workers ?? []), bot.session, sides.map((chat) => chat.id));
  const mainCurrent = pathname === `/bots/${bot.id}` || pathname === `/sessions/${bot.session}`;
  const current = (worker: TaskSummary) => pathname === "/sessions/" + worker.session;
  const workerRow = (worker: TaskSummary) => <WorkerRow key={worker.session} bot={bot} worker={worker} current={current(worker)} />;
  const rows = (
    <>
      {!flat && (
        <Link to="/bots/$id" params={{ id: bot.id }} aria-current={mainCurrent ? "page" : undefined} className={cn(chatRow, "text-text", mainCurrent && "bg-active")}>
          <ChatMark running={bot.running} />
          <span className="min-w-0 flex-1 truncate">{m.sidebar_main_chat()}</span>
        </Link>
      )}
      {tree.main.map(workerRow)}
      <SideChatRows bot={bot} sides={sides} pathname={pathname} below={(chat) => tree.sides.get(chat.id)?.map(workerRow)} />
      {tree.loose.length > 0 && (
        <>
          <div className="px-2.5 pt-1.5 pb-0.5 text-small text-faint">{m.sidebar_workers()}</div>
          {tree.loose.map(workerRow)}
        </>
      )}
      <FinishedWorkers bot={bot.id} workers={tree.finished} current={current} row={workerRow} />
      <ArchivedChats
        bot={bot}
        pathname={pathname}
        workerRow={(worker) => <WorkerRow key={worker.session} bot={bot} worker={worker} archived current={current(worker)} />}
      />
    </>
  );
  if (!flat) return rows;
  return (
    <div className="flex flex-col gap-0.5 py-0.5">
      <FlatBotRow bot={bot} current={mainCurrent} />
      <div className={guide}>{rows}</div>
    </div>
  );
}

/** 展开后的那一层：一条细竖线对着 bot 头像的中线（头像 32 宽、行左内边距 8，中线在 24），这是侧栏里唯一的引导线。 */
const guide = "mt-0.5 ml-6 flex flex-col gap-0.5 border-l border-control pl-2";

/** 只有一个 bot 时的 bot 行：它就是主对话；右侧「+」新建对话。 */
function FlatBotRow({ bot, current }: { bot: BotRow; current: boolean }) {
  const newChat = useNewChat(bot);
  return (
    <div className={cn("group relative flex items-center rounded-inner transition-colors hover:bg-hover", current && "bg-active")}>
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
        <span className="col-span-2 truncate text-small text-faint">{isSilentReply(bot.last_message) ? m.reply_silent() : bot.last_message || statusLabel(bot.status)}</span>
      </Link>
      <IconButton
        name="plus"
        size="sm"
        label={m.chat_new_for({ name: bot.name })}
        title={m.chat_new_for({ name: bot.name })}
        disabled={newChat.busy}
        onClick={() => void newChat.start()}
        className="mt-2 mr-1.5 size-6 self-start rounded-full text-faint hover:bg-active"
      />
    </div>
  );
}

/** 底部折叠组「已完成的后台任务 · n」：做完的 worker 不分谁派的收在这里，默认折起（正开着其中一个时展开）；展开 / 收起按 bot 记住。 */
function FinishedWorkers({ bot, workers, current, row }: { bot: string; workers: readonly TaskSummary[]; current: (worker: TaskSummary) => boolean; row: (worker: TaskSummary) => ReactNode }) {
  const inside = workers.find(current);
  const [open, setExpanded] = useExpanded(expandId("finished", bot), inside ? inside.session : null);
  if (!workers.length) return null;
  return (
    <>
      <button type="button" aria-expanded={open} onClick={() => setExpanded(!open)} className={cn(chatRow, "w-full text-left text-faint narrow:min-h-10")}>
        <span className="grid size-4 shrink-0 place-items-center">
          <Icon name="right" className={cn("size-3 transition-transform", open && "rotate-90")} />
        </span>
        <span className="min-w-0 flex-1 truncate">{m.activity_done({ count: workers.length })}</span>
      </button>
      {open && workers.map(row)}
    </>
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
          <IconButton
            name="more"
            size="sm"
            label={m.worker_menu({ title })}
            className="absolute top-1.5 right-1 size-6 rounded-full text-faint opacity-0 transition-opacity group-hover/worker:opacity-100 hover:bg-active focus-visible:opacity-100 data-[state=open]:opacity-100 narrow:absolute [@media(hover:none)]:opacity-100"
          />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          {actions.items}
        </DropdownMenuContent>
      </DropdownMenu>
      {actions.dialog}
    </div>
  );
}

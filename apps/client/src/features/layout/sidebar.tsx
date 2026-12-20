import type { BotRow, TaskSummary } from "@komo/protocol";
import { useAllChats, useBotActivity, useBots, useSessionSummary } from "@komo/api";
import { Link, useNavigate, useRouterState } from "@tanstack/react-router";
import { type ComponentProps, type ReactNode, useState } from "react";
import { Icon, type IconName } from "@/components/icon";
import { Logo } from "@/components/logo";
import { IconButton } from "@/components/ui/icon-button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { NewBotDialog } from "@/features/bots/new-bot-dialog";
import { useSessionActions } from "@/features/sessions/session-actions";
import { WorkerMark, workerPreview, workerTitle, workerTone } from "@/features/sessions/worker";
import { needsOwner, statusLabel } from "@/features/bots/model";
import { openPalette } from "@/features/palette/store";
import { openSettings, useSettingsState } from "@/features/settings/store";
import { formatChatTime } from "@/lib/format";
import { readStored, writeStored } from "@/lib/storage";
import { cn } from "@/lib/utils";
import { isSilentReply } from "@/lib/silent-reply";
import { m } from "@/paraglide/messages.js";
import { ArchivedChats, ownedBy, SideChatRows, useNewChat, useSideChats } from "./bot-chat-list";
import { botRowLink, botTree, flatSingleWorkers, onMainChat, shouldExpandSingleWorkers, SINGLE_WORKER_LIMIT, visibleWorkers } from "./tree";
import { expandId, useExpanded } from "./expand-memory";
import { botKeyOf, isAutomationsPath } from "./paths";
import { useSettingsProblem } from "./settings-problem";

const item =
  "relative flex h-[34px] w-full cursor-pointer items-center gap-2.5 rounded-control px-2.5 text-left text-body text-muted no-underline transition-colors hover:bg-hover hover:text-text";
const on = "bg-active font-medium text-text";
const chatRow =
  "flex min-h-[34px] min-w-0 cursor-pointer items-center gap-2 rounded-control px-2.5 py-1.5 text-label leading-5 text-muted no-underline transition-colors hover:bg-hover hover:text-text";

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
  const waiting = bots.data?.waiting_count ?? 0;
  return (
    <nav
      aria-label={m.nav_label()}
      className={cn(
        "flex min-h-0 flex-col bg-ground px-2.5 pt-2.5 pb-2.5",
        !full && "border-r border-rule",
        full && "flex-1 pt-[max(0.75rem,env(safe-area-inset-top))]",
      )}
    >
      <div className="rail-logo flex h-9 items-center gap-2 px-2">
        <Logo className="size-5.5" />
        <span className="text-section-title font-semibold tracking-tight">komo</span>
        <div className="ml-auto flex items-center gap-0.5">
          <IconButton
            name="search"
            size="sm"
            label={m.nav_search()}
            title={`${m.nav_search()} (⌘K)`}
            onClick={openPalette}
            className={cn(toggle, "size-8 text-muted hover:text-text", full && "size-11")}
          />
          {onCollapse && (
            <IconButton name="sidebar" size="sm" label={m.nav_sidebar_hide()} onClick={onCollapse} className={cn(toggle, "size-8 text-muted hover:text-text")} />
          )}
          {full && (
            <IconButton label={label} aria-pressed={settingsOpen} onClick={() => openSettings()} className={cn(toggle, "relative size-11")}>
              <Icon name="gear" />
              {problem && <span aria-hidden="true" className={cn("absolute top-2 right-2 size-2 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
            </IconButton>
          )}
        </div>
      </div>

      {single ? (
        <SingleBotBody bot={single} full={full} pathname={pathname} waiting={waiting} />
      ) : (
        <>
          {!full && <Destinations waiting={waiting} pathname={pathname} />}
          <div className="mt-4 flex items-center justify-between px-2.5 pb-1 text-small font-medium text-faint">
            <span>{m.nav_bots()}</span>
            <IconButton name="plus" size="sm" label={m.bots_new()} onClick={() => setCreating(true)} className="-mr-1 size-6 rounded-control text-faint hover:bg-hover hover:text-text" />
          </div>
          <div className="-mx-1 flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto overscroll-contain px-1">
            {list.map((bot) => (
              <BotItem key={bot.id} bot={bot} pathname={pathname} />
            ))}
          </div>
        </>
      )}

      {!full && (
        <div className="flex items-center gap-1 pt-2">
          <button
            type="button"
            aria-label={label}
            title={label}
            aria-pressed={settingsOpen}
            onClick={() => openSettings()}
            className={cn(item, "min-w-0 flex-1", settingsOpen && on)}
          >
            <Icon name="gear" className="size-4.5 shrink-0" />
            <span className="truncate">{m.nav_settings()}</span>
            {problem && <span aria-hidden="true" className={cn("ml-auto size-2 shrink-0 rounded-full", problem === "down" ? "bg-negative" : "bg-wait-dot")} />}
          </button>
          {single && (
            <IconButton
              name="plus"
              size="sm"
              label={m.bots_new()}
              title={m.bots_new()}
              onClick={() => setCreating(true)}
              className={cn(toggle, "size-[34px] shrink-0 rounded-control text-faint hover:text-text")}
            />
          )}
        </div>
      )}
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
    <div className="mt-2 flex flex-col gap-0.5">
      <NavLink to="/activity" icon="inbox" label={m.nav_activity()} ariaLabel={waiting > 0 ? m.activity_waiting({ count: waiting }) : undefined} active={pathname.startsWith("/activity") || pathname.startsWith("/goals")}>
        {waiting > 0 && <span aria-hidden="true" className="ml-auto text-small font-medium text-muted tabular-nums">{waiting}</span>}
      </NavLink>
      <NavLink to="/automations" icon="clock" label={m.nav_automations()} active={isAutomationsPath(pathname)} />
    </div>
  );
}

/**
 * 单 Bot 模式（Duet 风格彻底扁平化）：
 * 1. 顶层 3 个 34px 单行主入口（主对话 / 动态 / 定时）
 * 2. 对话（Channels 风格）：节标题右侧「+」直接新建支线对话，平铺无缩进、无竖线
 * 3. 后台执行（Sessions 风格）：全量未归档 worker 按关注度平铺，默认 5 条 + 「显示全部 / 收起」
 */
function SingleBotBody({ bot, full, pathname, waiting }: { bot: BotRow; full: boolean; pathname: string; waiting: number }) {
  const activity = useBotActivity(bot.id);
  const sides = useSideChats(bot);
  const newChat = useNewChat(bot, sides);
  const mainCurrent = onMainChat(pathname, bot.id, bot.session);
  const activeSession = pathname.startsWith("/sessions/") ? pathname.slice("/sessions/".length) : undefined;
  const workers = flatSingleWorkers(activity.data?.workers ?? []);
  const [showAll, setShowAll] = useState(false);
  const autoExpand = shouldExpandSingleWorkers(workers, activeSession, SINGLE_WORKER_LIMIT);
  const expanded = showAll || autoExpand;
  const shownWorkers = expanded ? workers : workers.slice(0, SINGLE_WORKER_LIMIT);
  const hasMore = workers.length > SINGLE_WORKER_LIMIT;
  const current = (worker: TaskSummary) => pathname === "/sessions/" + worker.session;

  return (
    <>
      <div className="mt-2 flex flex-col gap-0.5">
        <Link {...botRowLink(bot.id)} aria-current={mainCurrent ? "page" : undefined} className={cn(item, mainCurrent && on)}>
          <BotAvatar bot={bot} className="size-4.5 text-[10px]" />
          <span className="min-w-0 flex-1 truncate">{bot.name}</span>
          <StatusDot bot={bot} inline className="ml-auto shrink-0" />
        </Link>
        {!full && (
          <>
            <NavLink to="/activity" icon="inbox" label={m.nav_activity()} ariaLabel={waiting > 0 ? m.activity_waiting({ count: waiting }) : undefined} active={pathname.startsWith("/activity") || pathname.startsWith("/goals")}>
              {waiting > 0 && <span aria-hidden="true" className="ml-auto text-small font-medium text-muted tabular-nums">{waiting}</span>}
            </NavLink>
            <NavLink to="/automations" icon="clock" label={m.nav_automations()} active={isAutomationsPath(pathname)} />
          </>
        )}
      </div>

      <div className="-mx-1 mt-4 flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto overscroll-contain px-1">
        <div className="flex items-center justify-between px-2.5 pb-1 text-small font-medium text-faint">
          <span>{m.sidebar_chats()}</span>
          <IconButton
            name="plus"
            size="sm"
            label={m.chat_new_for({ name: bot.name })}
            title={m.chat_new_for({ name: bot.name })}
            disabled={newChat.busy}
            onClick={() => void newChat.start()}
            className="-mr-1 size-6 rounded-control text-faint hover:bg-hover hover:text-text"
          />
        </div>
        <SideChatRows bot={bot} sides={sides} pathname={pathname} />

        {workers.length > 0 && (
          <div className="mt-4 flex flex-col gap-0.5">
            <div className="px-2.5 pb-1 text-small font-medium text-faint">{m.sidebar_sessions()}</div>
            {shownWorkers.map((worker) => (
              <WorkerRow key={worker.session} bot={bot} worker={worker} current={current(worker)} compact />
            ))}
            {hasMore && (
              <button
                type="button"
                aria-expanded={expanded}
                onClick={() => setShowAll((prev) => !prev)}
                className={cn(chatRow, "w-full justify-start text-left text-faint hover:text-text")}
              >
                <span>{expanded ? m.sidebar_show_less() : m.sidebar_show_all()}</span>
              </button>
            )}
          </div>
        )}

        <div className="mt-2 flex flex-col gap-0.5">
          <ArchivedChats
            bot={bot}
            pathname={pathname}
            workerRow={(worker) => <WorkerRow key={worker.session} bot={bot} worker={worker} archived compact current={current(worker)} />}
          />
        </div>
      </div>
    </>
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
export function StatusDot({ bot, inline = false, className }: { bot: BotRow; inline?: boolean; className?: string }) {
  const status = statusLabel(bot.status);
  if (needsOwner(bot.status)) {
    return <span role="img" aria-label={status} className={cn(inline ? "size-2" : "size-2.5", "rounded-full border-2 border-wait-dot bg-surface", className)} />;
  }
  if (bot.running) {
    return (
      <span
        role="img"
        aria-label={status}
        className={cn(
          inline ? "size-2" : "size-2.5 shadow-[0_0_0_2px_var(--color-ground)]",
          "animate-breathe rounded-full bg-accent",
          className,
        )}
      />
    );
  }
  return null;
}

/**
 * 多个 bot 时的一行：它本身就是这个 bot 的主对话（点名字、摘要区域进主对话，在主对话时高亮，同只有一个 bot 时的 `FlatBotRow`）。
 * 头像（右下角状态点）、名字、时间、最后一句；「+」新建对话（展开时常显），小箭头展开它的支线与 worker，这两个都不跳页。
 */
function BotItem({ bot, pathname }: { bot: BotRow; pathname: string }) {
  // 折起时行上只用 bot 行自己的字段，不取它的对话列表；开着的是不是它的支线，用不分 bot 的那一份对话（各 bot 共用一个请求，
  // 对话页也在用），只在开着某段会话时取
  const onSession = pathname.startsWith("/sessions/");
  const onMain = onMainChat(pathname, bot.id, bot.session);
  const every = useAllChats(onSession && !onMain).data?.chats;
  const inSide = onSession && !onMain && !!every?.some((chat) => pathname === `/sessions/${chat.id}` && !chat.main && ownedBy(chat, bot));
  const current = botKeyOf(pathname) === bot.id;
  // 开着的是不是它派出的 worker：看这段会话是谁派的（摘要里的 home），派它的是这个 bot 的主对话或支线就算
  const parent = useSessionSummary(onSession ? pathname.slice("/sessions/".length) : undefined, onSession && !onMain && !current && !inSide).data?.home;
  const inWorker = !!parent && (parent === bot.session || !!every?.some((chat) => chat.id === parent && ownedBy(chat, bot)));
  // 展开 / 收起由用户决定（记在 localStorage，按 bot id）；路由落在它下面（含主对话）只会让它展开，不会让它收起（expand-memory.ts）
  const [open, setOpen] = useExpanded(expandId("bot", bot.id), onMain || current || inSide || inWorker ? pathname : null);
  const newChat = useNewChat(bot);
  // 在主对话时 bot 行高亮（原来展开层里「主对话」行的选中样式）；在它的设置等子页、又折着时也高亮，好知道在哪个 bot 下
  return (
    <div>
      <div className={cn("group relative flex items-center rounded-control transition-colors hover:bg-hover", (onMain || (current && !open)) && "bg-active")}>
        <Link {...botRowLink(bot.id)} aria-current={onMain ? "page" : undefined} className={botRowLinkClass}>
          <BotRowBody bot={bot} />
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
 * 一个 bot 展开后的那一层（DESIGN.md「对话与 worker」；分组规则在 `tree.ts`）：全部平铺在同一缩进——主对话派出的 worker、
 * 支线对话各自跟着它派出的 worker、派它的会话不在这里的 worker（前面一行小字「后台任务」），最底下两个折叠组「已完成的后台任务 · n」
 * 与「已归档（n）」。worker 用 git-fork 图标、字色比对话浅一档表示派生，不再缩一层、不再画第二条竖线。新对话在 bot 行右侧的「+」。
 * 主对话没有单独一行：bot 行就是主对话（多个 bot 时是 `BotItem`，只有一个 bot 时 `flat` 画 `FlatBotRow`），下面同样一条引导线。
 */
function BotChats({ bot, pathname }: { bot: BotRow; pathname: string }) {
  const activity = useBotActivity(bot.id);
  const sides = useSideChats(bot);
  const tree = botTree(visibleWorkers(activity.data?.workers ?? []), bot.session, sides.map((chat) => chat.id));
  const current = (worker: TaskSummary) => pathname === "/sessions/" + worker.session;
  const workerRow = (worker: TaskSummary) => <WorkerRow key={worker.session} bot={bot} worker={worker} current={current(worker)} />;
  return (
    <>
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
}

/** 展开后的那一层：一条细竖线对着 bot 头像的中线（头像 32 宽、行左内边距 8，中线在 24），这是多 bot 侧栏里唯一的引导线。 */
const guide = "mt-0.5 ml-6 flex flex-col gap-0.5 border-l border-control pl-2";

const botRowLinkClass = "grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2.5 py-2 pr-1 pl-2 text-text no-underline";

/** bot 行（即主对话）链接里的内容：头像带状态点、名字、时间、最后一句。 */
function BotRowBody({ bot }: { bot: BotRow }) {
  return (
    <>
      <span className="relative row-span-2">
        <BotAvatar bot={bot} />
        <StatusDot bot={bot} className="absolute -right-0.5 -bottom-0.5" />
      </span>
      <span className="truncate text-body font-medium">{bot.name}</span>
      <span className="text-small text-faint tabular-nums">{bot.last_message ? formatChatTime(bot.last_message_at) : ""}</span>
      <span className="col-span-2 truncate text-small text-faint">{isSilentReply(bot.last_message) ? m.reply_silent() : bot.last_message || statusLabel(bot.status)}</span>
    </>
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

function WorkerRow({ bot, worker, current, archived = false, compact = false }: { bot: BotRow; worker: TaskSummary; current: boolean; archived?: boolean; compact?: boolean }) {
  const navigate = useNavigate();
  const [menu, setMenu] = useState(false);
  const when = worker.ended_at ?? worker.started_at;
  const tone = archived ? undefined : workerTone(worker.state, worker.outcome);
  const preview = compact ? "" : workerPreview(worker.last_message);
  const title = workerTitle(worker.title, worker.handle);
  const compactStatus =
    compact && !archived && tone && tone !== "done"
      ? tone === "waiting"
        ? { text: m.worker_status_needs_input(), cls: "text-negative" }
        : tone === "running"
          ? { text: m.worker_status_running(), cls: "text-accent" }
          : { text: m.worker_status_failed(), cls: "text-negative" }
      : null;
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
        className={cn(
          chatRow,
          compact ? (compactStatus ? "items-start" : "items-center") : "items-start",
          "pr-8 [@media(hover:none)]:pr-8",
          archived ? "text-faint" : compact && "text-text",
          current && "bg-active text-text",
        )}
      >
        <WorkerMark tone={tone} className={cn(compact ? (compactStatus ? "mt-0.5" : "") : "mt-0.5", archived && "text-faint")} />
        <span className="min-w-0 flex-1">
          <span className="block truncate">{title}</span>
          {compactStatus && <span className={cn("block truncate text-small leading-4", compactStatus.cls)}>{compactStatus.text}</span>}
          {preview && <span className="block truncate text-small leading-4.5 text-faint">{preview}</span>}
        </span>
        {!compact && (
          <span className="shrink-0 text-small text-faint tabular-nums narrow:hidden group-focus-within/worker:invisible group-hover/worker:invisible">{formatChatTime(when)}</span>
        )}
      </Link>
      <DropdownMenu open={menu} onOpenChange={setMenu}>
        <DropdownMenuTrigger asChild>
          <IconButton
            name="more"
            size="sm"
            label={m.worker_menu({ title })}
            className={cn(
              "absolute right-1 size-6 rounded-full text-faint opacity-0 transition-opacity group-hover/worker:opacity-100 group-focus-within/worker:opacity-100 hover:bg-active focus-visible:opacity-100 data-[state=open]:opacity-100 narrow:absolute [@media(hover:none)]:opacity-100",
              compact && !compactStatus ? "top-1/2 -translate-y-1/2" : "top-1.5",
            )}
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

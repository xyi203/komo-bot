import {
  fetchSessionSummary,
  keys,
  useRunReceipts,
  prefetchSuggestions,
  useAllChats,
  useBots,
  useInterventions,
  useMemoryChanges,
  useQueuedInputs,
  useModels,
  useSessionChanges,
  useSessionEvents,
  useSessions,
  useSessionTree,
} from "@komo/api";
import type { BotRow, InterventionSummary, RunChanges, RunMemoryChanges } from "@komo/protocol";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { Icon } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { BotHeader } from "@/features/bots/bot-header";
import { BotPanel } from "@/features/bots/bot-panel";
import { closeBotPanel, openBotPanel, toggleBotPanel, useBotPanel } from "@/features/bots/bot-panel-store";
import { rememberChat } from "@/features/bots/last-chat";
import { BrowserPane, desktopBrowser, useBrowserOpen } from "@/features/browser/browser-pane";
import { contextBoundary, contextView } from "@/features/composer/context-usage";
import { Composer } from "@/features/composer/composer";
import { useSend } from "@/features/composer/use-send";
import { ConversationProvider, type ConversationContext, type ProcessTab } from "@/features/conversation/context";
import { foldEvents, type Turn } from "@/features/conversation/model";
import { carriedSuggestionIds } from "@/features/conversation/suggestion-cards";
import { queuedRuns } from "@/features/conversation/queue";
import { Thread } from "@/features/conversation/thread";
import { PanelLauncher, type PanelEntry } from "@/features/process/panel-launcher";
import { ProcessPanel } from "@/features/process/process-panel";
import { waitingFor } from "@/features/activity/waiting";
import { isArchived, isLive } from "@/features/sessions/model";
import { SessionMenu } from "@/features/sessions/session-actions";
import { sessionTitle } from "@/features/sessions/title";
import { workerTitle } from "@/features/sessions/worker";
import { useTraceUi } from "@/features/trace/state";
import { formatUsd } from "@/lib/format";
import { errorText } from "@/lib/errors";
import { setStreamStatus } from "@/lib/stream-status";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { ChatLayout, SkeletonThread } from "./chat-layout";
import { SessionHero } from "./session-hero";
import { ModelChip } from "./model-chip";
import { PendingCards } from "./pending-cards";
import { WaitingPopover } from "./waiting-popover";

const NO_INTERVENTIONS: readonly InterventionSummary[] = [];

/**
 * 一段会话的页面（docs/web.md §2–§4，docs/lean.md §9.7）：`bot` 给了就是这个 bot 的主会话（`/bots/$id`），顶栏是 bot 名、状态与下一次
 * automation 的时间，右栏是 bot 面板（默认收起，docs/redesign-product.md §4.3）；没给就是别的会话（`/sessions/$id`，比如 worker、定时触发的），顶栏是它的标题。
 * 中间是按 Run 排下来的正文，下面是输入框。换会话就整页重挂（`key`），状态清掉。
 */
export function SessionPage({ sessionId, bot }: { sessionId: string; bot?: BotRow }) {
  return <SessionBody key={sessionId} sessionId={sessionId} bot={bot} />;
}

function SessionBody({ sessionId, bot }: { sessionId: string; bot?: BotRow }) {
  const main = !!bot;
  // 不自己 4 秒轮询（那是全局前 50 个会话，任何地方有会话在跑都会触发）：这段对话自己的变化随事件流失效，
  // 它派出的 worker（kids）的进展由回执（有在跑的 5 秒一次）带回来，回执里 worker 的状态一变就重取一次
  const sessions = useSessions(true, { poll: false });
  const pendingInterventions = useInterventions();
  const { events, hasOlder, olderCost, olderLoading, olderError, loadOlder, status, error, delta, nestedCalls, stream, reload } = useSessionEvents(sessionId);
  const models = useModels();
  const changesQuery = useSessionChanges(sessionId);
  // 记忆回执只取正文窗口里的那几轮（往上翻出来的再补取）
  const runKey = useMemo(() => [...new Set((events ?? []).flatMap((event) => (event.run_id ? [event.run_id] : [])))].join(","), [events]);
  const windowRuns = useMemo(() => (runKey ? runKey.split(",") : []), [runKey]);
  const memoryQuery = useMemoryChanges(sessionId, windowRuns);
  // 各轮下的回执与主对话末尾的建议卡要等正文画出来才挂上：先取，不排在正文后面
  const queryClient = useQueryClient();
  const botId = bot?.id;
  const { data: receipts, refetch: refreshReceipts } = useRunReceipts(sessionId);
  const last = events?.at(-1);
  useEffect(() => {
    if (last?.type === "tool.result" || last?.type === "run.completed") void refreshReceipts();
  }, [last, refreshReceipts]);
  const workerStates = receipts?.receipts.map((r) => (r.task ? `${r.task.session}:${r.task.state}` : "")).join(",");
  const seenStates = useRef(workerStates);
  useEffect(() => {
    if (seenStates.current === workerStates) return;
    const first = seenStates.current === undefined;
    seenStates.current = workerStates;
    if (!first) void queryClient.invalidateQueries({ queryKey: keys.sessions.all });
  }, [workerStates, queryClient]);
  useEffect(() => {
    if (botId) prefetchSuggestions(queryClient, botId);
  }, [queryClient, sessionId, botId]);
  const trace = useTraceUi();
  const browserApi = desktopBrowser();
  const [browserOpen, setBrowserOpen] = useBrowserOpen();
  const showBrowser = !!browserApi && browserOpen;

  const listed = sessions.data?.find((s) => s.session === sessionId);
  const detail = useQuery({
    queryKey: keys.sessions.detail(sessionId),
    queryFn: () => fetchSessionSummary(sessionId),
    enabled: !main && !listed && !sessions.isLoading,
    retry: false,
  });
  const summary = listed ?? detail.data;
  const archived = !!summary && isArchived(summary);
  const view = useMemo(() => (events ? foldEvents(events, nestedCalls) : undefined), [events, nestedCalls]);
  const { pending, send, retry, stop } = useSend(sessionId, events, view?.runs ?? new Map());
  const kids = useMemo(() => waitingFor({ sessions: sessions.data }, isLive, sessionId).kids, [sessions.data, sessionId]);

  // worker（bot 派出去干活的后台会话，kind = task；DESIGN.md「对话与 worker」）：顶栏标「worker · #短号」，带回到派它那段对话的链接，没有开场白
  const worker = !bot && summary?.kind === "task";
  const handle = summary?.task ?? sessionId.slice(-4);
  const name = bot ? bot.name : worker ? workerTitle(summary?.title, handle) : sessionTitle(summary);
  // 别的会话（worker 等）的窄屏返回键回到派它的那个 bot；找不到就回 bot 列表
  const bots = useBots();
  const home = summary?.home;
  const homeBotRow = home ? bots.data?.bots.find((candidate) => candidate.session === home) : undefined;
  // 一个 bot 的支线对话（docs/redesign-product.md §4.1）没有 home：按对话列表行上的 `bot` 认它归谁；支线派出的 worker 按派它的那段支线认
  const allChats = useAllChats(!bot && !homeBotRow).data?.chats;
  const homeChat = home ? allChats?.find((chat) => chat.id === home) : undefined;
  const chatOwner = (home ? homeChat : allChats?.find((chat) => chat.id === sessionId))?.bot;
  const parentBotRow = homeBotRow ?? (chatOwner ? bots.data?.bots.find((candidate) => candidate.id === chatOwner) : undefined);
  const parentBot = parentBotRow?.id;
  // 记下这个 bot 开着哪段对话，切走再回来接着它；归档的不记（回来时也不在清单里）
  const chatBot = botId ?? (home ? undefined : chatOwner);
  useEffect(() => {
    if (chatBot) rememberChat(chatBot, botId ? undefined : sessionId);
  }, [chatBot, botId, sessionId]);
  const homeSummary = home ? sessions.data?.find((s) => s.session === home) : undefined;
  const homeLabel = homeBotRow
    ? m.sidebar_main_chat()
    : homeChat
      ? homeChat.title || m.chat_new()
      : homeSummary?.kind === "task"
        ? workerTitle(homeSummary.title, homeSummary.task)
        : homeSummary
          ? sessionTitle(homeSummary)
          : m.worker_home_fallback();
  const back = worker && home ? { session: homeBotRow ? undefined : home, bot: homeBotRow?.id, label: homeLabel } : undefined;
  const spentUsd = useMemo(() => {
    if (!events?.length) return summary?.cost?.run_usd;
    // 只取了尾部时，前面没取的那部分由 Gateway 算好给（`older_cost_usd`）
    let total = olderCost ?? 0;
    let any = olderCost !== undefined;
    for (const ev of events) {
      const data = ev.data as { cost_usd?: unknown } | undefined;
      if (data && typeof data.cost_usd === "number" && Number.isFinite(data.cost_usd)) {
        total += data.cost_usd;
        any = true;
      }
    }
    return any ? total : summary?.cost?.run_usd;
  }, [events, olderCost, summary?.cost?.run_usd]);
  // 连接状态给图标栏看；名字给浏览器标签
  useEffect(() => {
    setStreamStatus(stream);
    return () => setStreamStatus("idle");
  }, [stream]);
  useEffect(() => {
    document.title = `${name} · ${m.app_name()}`;
  }, [name]);

  // 过程面板：开着、看哪一轮、哪个标签。换对话整页重挂，状态跟着清掉
  const [panel, setPanel] = useState<{ run: string; tab: ProcessTab } | null>(null);
  // 面板入口（右上角侧栏开关）：右栏还没选面板时显示；选了就换成那个面板
  const [launcher, setLauncher] = useState(false);
  const changes = useMemo(() => new Map((changesQuery.data?.runs ?? []).map((r): [string, RunChanges] => [r.run, r])), [changesQuery.data]);
  const memoryChanges = useMemo(() => new Map((memoryQuery.data?.runs ?? []).map((r): [string, RunMemoryChanges] => [r.run, r])), [memoryQuery.data]);
  const [openFiles, setOpenFiles] = useState<Record<string, boolean>>({});
  const [reviewAt, setReviewAt] = useState<string | null>(null);
  const openProcess = useCallback((run: string, tab: ProcessTab = "steps") => {
    setLauncher(false);
    setPanel({ run, tab });
  }, []);
  const inspect = useCallback(
    (resultEvent: string) => {
      setPanel((prev) => prev && { ...prev, tab: "trace" });
      trace.setRange(null);
      trace.select(resultEvent, true);
      requestAnimationFrame(() => requestAnimationFrame(() => document.getElementById(`tr-${resultEvent}`)?.scrollIntoView({ block: "center" })));
    },
    [trace],
  );
  const review = useCallback(
    (run: string, index: number) => {
      setOpenFiles((previous) => ({ ...previous, [`${run}:${index}`]: true }));
      setReviewAt(`cg-${run}-${index}`);
      setLauncher(false);
      setPanel({ run, tab: "changes" });
    },
    [],
  );

  // 入口里的几项：过程与轨迹定位到最近一轮，改动定位到最近改过文件的那一轮；浏览器只在桌面壳里有
  const closeLauncher = useCallback(() => setLauncher(false), []);
  const entries = useMemo<PanelEntry[]>(() => {
    const turns = (view?.items ?? []).filter((item): item is Turn => item.kind === "turn");
    const last = turns.at(-1)?.run;
    const changed = turns.findLast((t) => (changes.get(t.run)?.total ?? 0) > 0)?.run;
    const list: PanelEntry[] = [
      { key: "p", icon: "steps", label: m.proc_title(), hint: last ? m.panel_process_hint() : m.panel_none_yet(), disabled: !last, onOpen: () => last && openProcess(last, "steps") },
      {
        key: "c",
        icon: "diff",
        label: m.proc_tab_changes(),
        hint: changed ? m.panel_changes_hint() : last ? m.panel_no_changes() : m.panel_none_yet(),
        disabled: !changed,
        onOpen: () => changed && openProcess(changed, "changes"),
      },
      { key: "t", icon: "clock", label: m.proc_tab_trace(), hint: last ? m.panel_trace_hint() : m.panel_none_yet(), disabled: !last, onOpen: () => last && openProcess(last, "trace") },
    ];
    if (browserApi)
      list.push({
        key: "b",
        icon: "globe",
        label: m.browser_title(),
        hint: showBrowser ? m.browser_close() : m.panel_browser_hint(),
        active: showBrowser,
        onOpen: () => {
          setBrowserOpen(!showBrowser);
          setLauncher(false);
        },
      });
    return list;
  }, [view, changes, browserApi, showBrowser, setBrowserOpen, openProcess]);

  // 全部未答复的介入：投进对话的提问按句柄认领自己那条（`ReplyView`）
  const interventions = pendingInterventions.data?.interventions ?? NO_INTERVENTIONS;
  const conversation = useMemo<ConversationContext>(
    () => ({ changes, memoryChanges, processRun: panel?.run ?? null, openProcess, inspect, review, interventions, session: sessionId }),
    [changes, memoryChanges, panel?.run, openProcess, inspect, review, interventions, sessionId],
  );

  // 滚动：对话在底部时跟着长；第一次出内容落到底
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const opened = useRef(false);
  // 往上补了更早的一截：补之前记下离底部多远，补完按它放回去，眼前这一屏原地不动
  const keepFromBottom = useRef<number | null>(null);
  const showOlder = useCallback(
    () =>
      void loadOlder(() => {
        const el = scroller.current;
        if (el) keepFromBottom.current = el.scrollHeight - el.scrollTop;
      }),
    [loadOlder],
  );
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !view) return;
    if (keepFromBottom.current !== null) {
      el.scrollTop = el.scrollHeight - keepFromBottom.current;
      keepFromBottom.current = null;
    } else if (!opened.current || atBottom.current) {
      el.scrollTop = el.scrollHeight;
      opened.current = true;
    }
  }, [view, delta, pending, receipts]);

  // 正在换页（比如点了对话列的加号，新页面的代码还在加载）时旧输入框立刻不再收话：否则这时敲的字会发进这段对话
  const navigating = useRouterState({ select: (state) => state.status === "pending" });
  const ready = status === "ready" && !archived && !navigating;
  // 「正在输入」只给真在跑的 Run；停住等你答复的（`waiting`）由投进对话的提问和对话列的黄点表示
  const busy = [...(view?.runs.values() ?? [])].some((run) => !run.waiting);
  // 只有排队、还没有话的那几轮：向 Gateway 要原话，刷新后、别的设备发的也画成气泡
  const waitingRuns = useMemo(() => (view ? queuedRuns(view.items.filter((item): item is Turn => item.kind === "turn")) : []), [view]);
  const queuedInputs = useQueuedInputs(sessionId, waitingRuns).data?.items;
  // 顶栏「⋯」里的归档 / 删除：worker 与支线对话才有（主对话、定时会话不给）；删除后回派它的对话或它的 bot
  const navigate = useNavigate();
  const menuTarget =
    !main && summary && (worker || summary.kind === "normal") ? { id: sessionId, title: name, worker, archived, running: busy } : undefined;
  const leave = () => {
    if (home) void navigate({ to: "/sessions/$sessionId", params: { sessionId: home } });
    else if (parentBot) void navigate({ to: "/bots/$id", params: { id: parentBot } });
    else void navigate({ to: "/" });
  };
  // 还没说过一句话的会话：标题、输入框、常用操作一起居中（Grok 式空状态），发出第一句话后回到输入框在底部的样子
  const empty = status === "ready" && !!view && !view.items.length && !pending.length && !view.runs.size;
  const closePanel = () => setPanel(null);
  const sideOpen = !!panel || launcher;
  const toggleSide = () => {
    if (sideOpen) {
      setPanel(null);
      setLauncher(false);
    } else setLauncher(true);
  };
  // bot 面板与过程面板、面板入口共用右栏：默认收起；过程面板或入口开着时让位，关掉它们又回来。worker 等会话给派它的那个 bot 的面板
  const panelBot = bot ?? parentBotRow;
  // 已加载的消息里建议卡带着的建议：末尾的待处理卡片不再重复列它们
  const panelBotId = panelBot?.id;
  const carried = useMemo(() => (view && panelBotId ? carriedSuggestionIds(view.items, panelBotId) : new Set<string>()), [view, panelBotId]);
  const botPanel = useBotPanel();
  const botPanelShown = !!panelBot && botPanel.open && !sideOpen;
  // 空闲压缩没有 run.completed。只在过程或用量面板打开时取树，输入框直接用事件流。
  const needsTree = !!panel || (botPanelShown && botPanel.tab === "usage");
  const tree = useSessionTree(sessionId, needsTree);
  const boundaryId = useMemo(() => events?.findLast(contextBoundary)?.event_id, [events]);
  useEffect(() => {
    if (boundaryId) void queryClient.invalidateQueries({ queryKey: keys.session(sessionId).tree });
  }, [boundaryId, queryClient, sessionId]);
  const usageTree = needsTree && !tree.isFetching ? tree.data : undefined;
  const context = useMemo(() => contextView(view, usageTree, models.data, events), [view, usageTree, models.data, events]);
  const onBotPanelButton = () => {
    if (sideOpen) {
      setPanel(null);
      setLauncher(false);
      openBotPanel();
    } else toggleBotPanel();
  };
  const needsYou = !!panelBot && panelBot.needs_you + panelBot.asks > 0;
  return (
    <ConversationProvider value={conversation}>
      <ChatLayout
        name={name}
        title={<BotHeader bot={panelBot} chat={main ? m.sidebar_main_chat() : name} main={main} worker={worker ? { handle, back } : undefined} />}
        backBot={bot ? undefined : parentBot}
        backTo={back?.session}
        backLabel={back ? m.worker_back_to({ title: back.label }) : undefined}
        hero={empty && !worker && !bot?.asks && !archived ? <SessionHero bot={panelBot} session={sessionId} /> : undefined}
        scroller={scroller}
        onScroll={(el) => {
          atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
        }}
        corner={
          <>
            <WaitingPopover sessionId={sessionId} kids={kids} />
            {menuTarget && <SessionMenu target={menuTarget} onGone={leave} />}
            {panelBot && (
              <IconButton
                label={botPanelShown ? m.bot_panel_close() : needsYou ? m.bot_panel_open_waiting() : m.bot_panel_open()}
                aria-pressed={botPanelShown}
                onClick={onBotPanelButton}
                className={cn("relative narrow:size-11 narrow:after:inset-0", botPanelShown && "bg-active text-text")}
              >
                <Icon name="bot" />
                {needsYou && <span aria-hidden="true" className="absolute top-1 right-1 size-2 rounded-full bg-wait-dot shadow-[0_0_0_2px_var(--color-surface)]" />}
              </IconButton>
            )}
            <IconButton
              name="panel-right"
              label={sideOpen ? m.panel_close() : m.panel_open()}
              aria-expanded={sideOpen}
              onClick={toggleSide}
              className={cn("narrow:size-11 narrow:after:inset-0", sideOpen && "bg-active text-text")}
            />
          </>
        }
        aside={showBrowser && browserApi ? <BrowserPane api={browserApi} sessionId={sessionId} onClose={() => setBrowserOpen(false)} /> : undefined}
        panel={
          panel && view && events ? (
            <ProcessPanel
              view={view}
              events={events}
              tree={tree.data}
              run={panel.run}
              tab={panel.tab}
              changes={changes}
              changesUi={{
                open: openFiles,
                toggle: (key, current) => setOpenFiles((previous) => ({ ...previous, [key]: !current })),
                reviewAt,
                clearReviewAt: () => setReviewAt(null),
              }}
              trace={trace}
              kids={kids.filter((kid) => receipts?.receipts.some((row) => row.run === panel.run && row.task?.session === kid.session))}
              delta={!!delta}
              onTab={(tab) => setPanel({ ...panel, tab })}
              onRun={(run) => setPanel({ ...panel, run })}
              onClose={closePanel}
            />
          ) : launcher ? (
            <PanelLauncher entries={entries} onClose={closeLauncher} />
          ) : botPanelShown && panelBot ? (
            <BotPanel bot={panelBot} usage={{ context, spentUsd, priced: !!summary?.cost?.priced }} onClose={closeBotPanel} />
          ) : undefined
        }
        composer={
          <Composer
            sessionId={sessionId}
            main={main}
            context={context}
            model={<ModelChip sessionId={sessionId} busy={busy} />}
            disabled={!ready}
            archived={archived}
            busy={busy}
            onStop={stop}
            onSend={(text, options) => {
              atBottom.current = true;
              send(text, options);
            }}
            spent={summary?.cost?.priced && spentUsd !== undefined ? formatUsd(spentUsd) : undefined}
          />
        }
      >
        {status === "loading" ? (
          <SkeletonThread />
        ) : status === "error" ? (
          <div className="mx-auto mt-12 max-w-130 text-center text-read leading-6">
            <p className="mb-1.5">{m.session_load_error({ message: errorText(error) })}</p>
            <button type="button" className="mt-2 cursor-pointer font-medium text-text underline underline-offset-3" onClick={reload}>
              {m.retry()}
            </button>
          </div>
        ) : (
          view && (
            <>
              {hasOlder && <OlderHistory scroller={scroller} loading={olderLoading} error={olderError} onLoad={showOlder} />}
              <Thread receipts={receipts?.receipts ?? []} view={view} delta={delta} pending={pending} known={queuedInputs} kids={kids} isHome={main} busy={busy} onRetry={retry} />
              {main && panelBot && <PendingCards bot={panelBot.id} carried={carried} />}
            </>
          )
        )}
      </ChatLayout>
    </ConversationProvider>
  );
}

/**
 * 正文只取了尾部时顶上的一行：滚到离它一屏以内就往前补一页（`useSessionEvents` 的 `loadOlder`），
 * 补完它还在顶上就接着补；没取到写原因与重试。
 */
function OlderHistory({ scroller, loading, error, onLoad }: { scroller: RefObject<HTMLDivElement | null>; loading: boolean; error: unknown; onLoad: () => void }) {
  const row = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = row.current;
    if (!el || loading || error) return;
    const observer = new IntersectionObserver((entries) => entries.some((entry) => entry.isIntersecting) && onLoad(), {
      root: scroller.current,
      rootMargin: "100% 0px 0px 0px",
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [scroller, loading, error, onLoad]);
  return (
    <div ref={row} className="pt-4 pb-2 text-center text-small text-faint">
      {error ? (
        <>
          {m.thread_older_error({ message: errorText(error) })} ·{" "}
          <button type="button" className="cursor-pointer font-medium text-text underline underline-offset-3" onClick={onLoad}>
            {m.retry()}
          </button>
        </>
      ) : (
        m.thread_older_loading()
      )}
    </div>
  );
}

import { useBots, useInterventions, useMemoryChanges, useModels, useSessionChanges, useSessionEvents, useSessions, useSessionTree } from "@komo/api";
import type { BotRow, InterventionSummary, RunChanges, RunMemoryChanges } from "@komo/protocol";
import { Link, useRouterState } from "@tanstack/react-router";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { BotHeader } from "@/features/bots/bot-header";
import { BrowserPane, desktopBrowser, useBrowserOpen } from "@/features/browser/browser-pane";
import { contextView } from "@/features/composer/context-usage";
import { Composer } from "@/features/composer/composer";
import { useSend } from "@/features/composer/use-send";
import { ConversationProvider, type ConversationContext, type ProcessTab } from "@/features/conversation/context";
import { foldEvents, type Turn } from "@/features/conversation/model";
import { Thread } from "@/features/conversation/thread";
import { PanelLauncher, type PanelEntry } from "@/features/process/panel-launcher";
import { ProcessPanel } from "@/features/process/process-panel";
import { isArchived, isLive } from "@/features/sessions/model";
import { sessionTitle } from "@/features/sessions/title";
import { useTraceUi } from "@/features/trace/state";
import { formatTokens, formatUsd } from "@/lib/format";
import { errorText } from "@/lib/errors";
import { setStreamStatus } from "@/lib/stream-status";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { ChatLayout, SkeletonThread } from "./chat-layout";
import { SessionHeroPicks, SessionHeroTitle } from "./session-hero";
import { WaitingPopover } from "./waiting-popover";

const NO_INTERVENTIONS: readonly InterventionSummary[] = [];

/** 活动面板默认开着的最小窗口宽度：再窄它浮在对话上面（同过程面板），默认收起，由顶栏按钮打开。 */
const ACTIVITY_WIDE = "(min-width: 1181px)";

/** 右栏的活动面板：由 bot 页给，`close` 收起它。 */
export type ActivitySlot = (close: () => void) => ReactNode;

/**
 * 一段会话的页面（docs/web.md §2–§4，docs/lean.md §9.7）：`bot` 给了就是这个 bot 的主会话（`/bots/$id`），顶栏是 bot 名、状态与下一次
 * automation 的时间，右栏默认放 `activity`（活动面板）；没给就是别的会话（`/sessions/$id`，比如 worker、定时触发的），顶栏是它的标题。
 * 中间是按 Run 排下来的正文，下面是输入框。换会话就整页重挂（`key`），状态清掉。
 */
export function SessionPage({ sessionId, bot, activity }: { sessionId: string; bot?: BotRow; activity?: ActivitySlot }) {
  return <SessionBody key={sessionId} sessionId={sessionId} bot={bot} activity={activity} />;
}

function SessionBody({ sessionId, bot, activity }: { sessionId: string; bot?: BotRow; activity?: ActivitySlot }) {
  const main = !!bot;
  const sessions = useSessions(true);
  const pendingInterventions = useInterventions();
  const { events, status, error, delta, nestedCalls, stream, reload } = useSessionEvents(sessionId);
  const models = useModels();
  const changesQuery = useSessionChanges(sessionId);
  const memoryQuery = useMemoryChanges(sessionId);
  const trace = useTraceUi();
  const browserApi = desktopBrowser();
  const [browserOpen, setBrowserOpen] = useBrowserOpen();
  const showBrowser = !!browserApi && browserOpen;

  const summary = sessions.data?.find((s) => s.session === sessionId);
  const archived = !!summary && isArchived(summary);
  const view = useMemo(() => (events ? foldEvents(events, nestedCalls) : undefined), [events, nestedCalls]);
  const { pending, send, retry, stop } = useSend(sessionId, events, view?.runs ?? new Map());
  const kids = useMemo(() => (sessions.data ?? []).filter((s) => s.kind === "task" && s.home === sessionId && isLive(s)), [sessions.data, sessionId]);

  const name = bot ? bot.name : sessionTitle(summary);
  // 别的会话（worker 等）的窄屏返回键回到派它的那个 bot；找不到就回 bot 列表
  const bots = useBots();
  const parentBotRow = summary?.home ? bots.data?.bots.find((candidate) => candidate.session === summary.home) : undefined;
  const parentBot = parentBotRow?.id;
  const parentBotName = parentBotRow?.name ?? parentBot;
  const spentUsd = useMemo(() => {
    if (!events?.length) return summary?.cost?.run_usd;
    let total = 0;
    let any = false;
    for (const ev of events) {
      const data = ev.data as { cost_usd?: unknown } | undefined;
      if (data && typeof data.cost_usd === "number" && Number.isFinite(data.cost_usd)) {
        total += data.cost_usd;
        any = true;
      }
    }
    return any ? total : summary?.cost?.run_usd;
  }, [events, summary?.cost?.run_usd]);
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
  // 会话树很大，首屏不取：过程面板的系统提示要它；上下文占用只在还没有实报用量时拿它估算
  const tree = useSessionTree(sessionId, !!panel || (!!view && !view.usage));
  const context = useMemo(() => contextView(view, tree.data, models.data), [view, tree.data, models.data]);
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
      { key: "p", icon: "details", label: m.proc_title(), hint: last ? m.panel_process_hint() : m.panel_none_yet(), disabled: !last, onOpen: () => last && openProcess(last, "steps") },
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
    () => ({ changes, memoryChanges, processRun: panel?.run ?? null, openProcess, inspect, review, interventions }),
    [changes, memoryChanges, panel?.run, openProcess, inspect, review, interventions],
  );

  // 滚动：对话在底部时跟着长；第一次出内容落到底
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const opened = useRef(false);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !view) return;
    if (!opened.current || atBottom.current) {
      el.scrollTop = el.scrollHeight;
      opened.current = true;
    }
  }, [view, delta, pending]);

  // 正在换页（比如点了对话列的加号，新页面的代码还在加载）时旧输入框立刻不再收话：否则这时敲的字会发进这段对话
  const navigating = useRouterState({ select: (state) => state.status === "pending" });
  const ready = status === "ready" && !archived && !navigating;
  // 「正在输入」只给真在跑的 Run；停住等你答复的（`waiting`）由投进对话的提问和对话列的黄点表示
  const busy = [...(view?.runs.values() ?? [])].some((run) => !run.waiting);
  // 还没说过一句话的会话：标题、输入框、常用操作一起居中（Grok 式空状态），发出第一句话后回到输入框在底部的样子
  const empty = status === "ready" && !!view && !view.items.length && !pending.length && !view.runs.size;
  const [seed, setSeed] = useState<{ text: string; at: number }>();
  const closePanel = () => setPanel(null);
  const sideOpen = !!panel || launcher;
  const toggleSide = () => {
    if (sideOpen) {
      setPanel(null);
      setLauncher(false);
    } else setLauncher(true);
  };
  // 活动面板与过程面板、面板入口共用右栏：宽屏默认开着，过程面板或入口开着时让位，关掉它们又回来；窄屏默认收起
  const [activityOpen, setActivityOpen] = useState(() => typeof window !== "undefined" && window.matchMedia(ACTIVITY_WIDE).matches);
  const activityShown = !!activity && activityOpen && !sideOpen;
  const toggleActivity = () => {
    if (sideOpen) {
      setPanel(null);
      setLauncher(false);
      setActivityOpen(true);
    } else setActivityOpen(!activityOpen);
  };
  return (
    <ConversationProvider value={conversation}>
      <ChatLayout
        name={name}
        title={
          bot ? (
            <BotHeader bot={bot} />
          ) : parentBot ? (
            // worker 等会话：名字前面带上派它的 bot，点一下回到那个 bot 的主会话
            <span className="flex min-w-0 items-baseline gap-1.5 px-2">
              <Link to="/bots/$id" params={{ id: parentBot }} className="shrink-0 text-muted no-underline hover:text-text">
                {parentBotName}
              </Link>
              <span aria-hidden="true" className="text-faint">
                /
              </span>
              <span className="truncate">{name}</span>
            </span>
          ) : undefined
        }
        backBot={bot ? undefined : parentBot}
        hero={empty ? <SessionHeroTitle isHome={main} /> : undefined}
        heroFooter={empty && ready ? <SessionHeroPicks onPick={(text) => setSeed({ text, at: Date.now() })} /> : undefined}
        scroller={scroller}
        onScroll={(el) => {
          atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
        }}
        corner={
          <>
            <SessionUsageTag total={context.total} win={context.win} cost={summary?.cost} spentUsd={spentUsd} />
            <WaitingPopover sessionId={sessionId} kids={kids} />
            {activity && (
              <IconButton
                name="list"
                label={activityShown ? m.activity_close() : m.activity_open()}
                aria-pressed={activityShown}
                onClick={toggleActivity}
                className={cn(activityShown && "bg-active text-text")}
              />
            )}
            {bot && (
              <Link
                to="/bots/$id/settings"
                params={{ id: bot.id }}
                aria-label={m.bots_settings()}
                title={m.bots_settings()}
                className="grid size-8 cursor-pointer place-items-center rounded-control text-muted no-underline transition-colors hover:bg-hover hover:text-text narrow:size-11"
              >
                <Icon name="gear" />
              </Link>
            )}
            <IconButton
              name="panel-right"
              label={sideOpen ? m.panel_close() : m.panel_open()}
              aria-expanded={sideOpen}
              onClick={toggleSide}
              className={cn(sideOpen && "bg-active text-text")}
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
              kids={kids}
              delta={!!delta}
              onTab={(tab) => setPanel({ ...panel, tab })}
              onRun={(run) => setPanel({ ...panel, run })}
              onClose={closePanel}
            />
          ) : launcher ? (
            <PanelLauncher entries={entries} onClose={closeLauncher} />
          ) : activityShown ? (
            activity(() => setActivityOpen(false))
          ) : undefined
        }
        composer={
          <Composer
            sessionId={sessionId}
            main={main}
            context={context}
            disabled={!ready}
            archived={archived}
            busy={busy}
            onStop={stop}
            onSend={(text, options) => {
              atBottom.current = true;
              send(text, options);
            }}
            seed={seed}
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
          view && <Thread view={view} delta={delta} pending={pending} kids={kids} isHome={main} busy={busy} onRetry={retry} />
        )}
      </ChatLayout>
    </ConversationProvider>
  );
}

function SessionUsageTag({
  total,
  win,
  cost,
  spentUsd,
}: {
  total: number;
  win: number;
  cost?: { run_usd?: number; priced: boolean };
  spentUsd?: number;
}) {
  const hasCtx = total > 0 || win > 0;
  const hasCost = !!cost?.priced || spentUsd != null;
  if (!hasCtx && !hasCost) return null;

  const ctxPart = hasCtx ? (win > 0 ? `${formatTokens(total)}/${formatTokens(win)}` : formatTokens(total)) : "";
  const costPart = hasCost ? formatUsd(spentUsd ?? cost?.run_usd ?? 0) : "";
  const text = [ctxPart, costPart].filter(Boolean).join(" · ");
  const ratio = win > 0 ? total / win : 0;

  return (
    <span
      className={cn(
        "inline-flex h-8 max-w-72 items-center rounded-full px-3 text-small whitespace-nowrap tabular-nums max-[600px]:hidden",
        ratio >= 1
          ? "bg-pill-bad-bg text-pill-bad-ink"
          : ratio >= 0.8
            ? "bg-pill-wait-bg text-pill-wait-ink"
            : "bg-surface text-muted shadow-[0_0_0_1px_rgb(0_0_0/0.1)]",
      )}
    >
      <span className="truncate">{text}</span>
    </span>
  );
}

import type {
  FileDiff,
  HealthResponse,
  ModelsResponse,
  RunChanges,
  SessionChanges,
  SessionListResponse,
  SessionSummary,
  SuggestionListResponse,
  WireEvent,
} from "@komo/protocol";
import { useInfiniteQuery, useQuery, useQueryClient, type InfiniteData, type QueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  fetchEventPage,
  fetchEventTail,
  fetchInterventions,
  fetchModels,
  fetchRunChanges,
  fetchRunDiff,
  fetchSessionChanges,
  fetchSessionModel,
  searchSessions,
  fetchTree,
} from "./actions";
import { get } from "./http";
import { keys } from "./keys";
import type { NestedCallView } from "@komo/protocol";
import { subscribeSession, type StreamState } from "./sse";
import type { SessionTree } from "./types";

/** 主动看看的建议；给了 `agent` 只要这个 bot 的。 */
/** `all`：连已采纳 / 不用了的一起（对话里的建议卡要把处理过的留成一行）。 */
export const fetchSuggestions = (agent?: string, all?: boolean) => get<SuggestionListResponse>("/v1/suggestions", { agent, all: all || undefined });
export const fetchHealth = () => get<HealthResponse>("/healthz");
/** 全部会话，一次取完（不带 `limit`）。 */
export const fetchSessions = (all = false) =>
  get<SessionListResponse>("/v1/sessions", { all: all || undefined });

/** 会话列表一页的条数。 */
export const SESSION_PAGE = 50;

/** 会话列表的一页（最新创建的在前）；`cursor` 是上一页的 `next_cursor`。 */
export const fetchSessionPage = (all = false, cursor?: string, limit = SESSION_PAGE) =>
  get<SessionListResponse>("/v1/sessions", { all: all || undefined, limit, cursor });

/** 会话列表缓存的形状（按页）。 */
export type SessionPages = InfiniteData<SessionListResponse, string | undefined>;

export function useHealth() {
  // 连不上时 5 秒探一次：连接提示（设置图标上的点、对话页输入框上的一行字）要在 Gateway 回来后自己消失
  return useQuery({
    queryKey: keys.health,
    queryFn: fetchHealth,
    retry: false,
    // 好几处同时订阅（协议提示、图标栏、输入框），不设的话每挂一处就重取一次
    staleTime: 30_000,
    refetchInterval: (query) => (query.state.status === "error" ? 5000 : false),
  });
}

/** 这个会话有没有没跑完的 Run（排队、在跑或停在等待上）。 */
export function sessionUnfinished(session: SessionSummary): boolean {
  const state = session.current_state;
  return state === "accepted" || state === "queued" || state === "running" || state === "waiting";
}

/** 列表里有会话在跑时每 4 秒重取一次：别的会话（比如派出去的任务）的进展不走当前会话的事件流。 */
const LIVE_POLL_MS = 4000;

/**
 * 会话列表，按页取（每页 {@link SESSION_PAGE} 条，最新创建的在前）；`data` 是已取到的各页拼起来的数组，
 * `hasNextPage` / `fetchNextPage` 接着取下一页。重取时从第一页按新的游标逐页重来，不会漏掉被挤下去的会话。
 */
export function useSessions(all = false, options: { poll?: boolean } = {}) {
  const poll = options.poll ?? true;
  return useInfiniteQuery({
    queryKey: keys.sessions.list(all),
    queryFn: ({ pageParam }) => fetchSessionPage(all, pageParam),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    select: (data) => data.pages.flatMap((page) => page.sessions),
    refetchInterval: (query) =>
      poll && query.state.data?.pages.some((page) => page.sessions.some(sessionUnfinished)) ? LIVE_POLL_MS : false,
  });
}

/** 搜索弹窗的对话检索：关键词非空才查，结果按关键词缓存。 */
export function useSessionSearch(query: string, limit: number) {
  return useQuery({
    queryKey: keys.sessionSearch(query, limit),
    queryFn: ({ signal }) => searchSessions(query, limit, signal),
    select: (data) => data.hits,
    enabled: query !== "",
    retry: false,
    staleTime: 30_000,
  });
}

export function useModels() {
  return useQuery({ queryKey: keys.models, queryFn: fetchModels, select: (data: ModelsResponse) => data.models });
}

/** 还没答复的介入清单（停住的运行）：不随会话事件流来，半分钟取一次；对话页在最后一句投进来的话下面给答复按钮。 */
export function useInterventions() {
  return useQuery({ queryKey: keys.interventions, queryFn: fetchInterventions, refetchInterval: 30_000, retry: false });
}

export function useSessionTree(session: string | undefined, enabled = true) {
  return useQuery({
    queryKey: keys.session(session ?? "").tree,
    queryFn: () => fetchTree(session!),
    enabled: !!session && enabled,
    retry: false,
  });
}

/** 这个会话里 Gateway 还记得的各轮改动（旧 Gateway 没有这个接口：当作没有）。 */
export function useSessionChanges(session: string | undefined) {
  return useQuery({
    queryKey: keys.session(session ?? "").changes,
    queryFn: () => fetchSessionChanges(session!),
    enabled: !!session,
    retry: false,
  });
}

/** 一个文件的对比：点开才取，取到不再变（Gateway 重启过就取不到，错误由界面写出来）。 */
export function useRunDiff(run: string, index: number, enabled: boolean) {
  return useQuery<FileDiff>({
    queryKey: keys.runs.diff(run, index),
    queryFn: () => fetchRunDiff(run, index),
    enabled,
    staleTime: Infinity,
    retry: false,
  });
}

/**
 * 流式中的这一轮：同一轮 `(run, round)` 的 `assistant_delta` 拼起来，正式回复（`message.assistant`）一到就丢掉。
 * `text` 是回复正文，`thinking` 是同一轮的思考（推理摘要），两者各自边收边长。
 */
export interface Delta {
  run: string;
  round: number;
  text: string;
  thinking: string;
}

const TERMINAL = /^run\.(completed|failed|cancelled|abandoned)$/;

/** 一条失效：`exact` 只认这一个 key；否则按前缀，`predicate` 再筛。 */
interface SideKey {
  queryKey: readonly unknown[];
  exact?: boolean;
  predicate?: (key: readonly unknown[]) => boolean;
}

/**
 * 说话类事件（用户 / 助手的话、投进来的话、记忆）只改「最后一句与在跑」：bot 列表这一个 key（不连带 `bots` 前缀下的
 * 设置、已归档、开场白、文档）、没归档的对话列表、会话列表。
 */
export const SIDE_TALK: readonly SideKey[] = [
  { queryKey: keys.bots, exact: true },
  { queryKey: ["bots", "chats"], predicate: (key) => !(key[3] as { archived?: boolean } | undefined)?.archived },
  { queryKey: keys.sessions.all },
];

/**
 * Run 的进展（`run.*`）还可能改：介入（停住等你）、目标、定时、监听、动态、worker、bot 活动（派出的 worker、提问）。
 * 这些别处有各自的轮询，这里让当前会话自己引起的变化不必等下一拍。
 */
export const SIDE_RUN: readonly SideKey[] = [
  ...SIDE_TALK,
  { queryKey: keys.interventions },
  { queryKey: keys.matters },
  { queryKey: keys.automations },
  { queryKey: keys.monitors },
  { queryKey: keys.activity },
  { queryKey: keys.workers },
  { queryKey: ["bots", "activity"] },
];

/** 这条事件要不要重取侧栏 / 右栏、重取哪一档；跟这些无关的（工具调用、思考……）回 `undefined`。 */
export function sideScope(type: string): readonly SideKey[] | undefined {
  if (type.startsWith("run.")) return SIDE_RUN;
  if (/^(memory\.|message\.user$|message\.assistant$|host\.note$|line\.reply$)/.test(type)) return SIDE_TALK;
  return undefined;
}

/** 事件影响到侧栏和右栏的，按需重取那一块（合并成 400 ms 内一次；合并期间来过 `run.*` 就按宽的一档）。 */
function sideRefresher(queryClient: QueryClient) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let scope: readonly SideKey[] = [];
  const schedule = (next: readonly SideKey[]) => {
    if (next.length > scope.length) scope = next;
    clearTimeout(timer);
    timer = setTimeout(() => {
      const now = scope;
      scope = [];
      for (const { queryKey, exact, predicate } of now) {
        void queryClient.invalidateQueries({ queryKey, exact, predicate: predicate && ((query) => predicate(query.queryKey)) });
      }
    }, 400);
  };
  return { schedule, stop: () => clearTimeout(timer) };
}

/** 一条 Run 进终态：Gateway 收尾后改动才齐，`GET /v1/runs/{id}/changes` 会等它。 */
async function mergeRunChanges(queryClient: QueryClient, session: string, run: string) {
  let changes: RunChanges;
  try {
    changes = await fetchRunChanges(run);
  } catch {
    return; // 没记过（旧 Gateway、重启过）：没有卡片
  }
  queryClient.setQueryData<SessionChanges>(keys.session(session).changes, (previous) => {
    const runs = (previous?.runs ?? []).filter((r) => r.run !== run);
    return { runs: [...runs, changes] };
  });
}

export type EventsStatus = "loading" | "ready" | "error";

/** 正文缓存：取到的那一截事件；`older` 是前面还有没取的，`olderCost` 是没取的那部分的已花（美元）。 */
interface SessionEventsData {
  events: WireEvent[];
  next: number;
  older: boolean;
  olderCost?: number;
}

/**
 * 一个会话的正文：先取尾部一页（`GET /v1/sessions/{id}/events?last=`，最近二十来轮），再从 `next` 接 SSE 直播；
 * 更早的由 `loadOlder` 按 `before` 往前一页页补（对话页往上滚到顶时调）。到达的事件按 seq 去重后写进同一份
 * Query 缓存，界面从事件 fold 出正文（刷新即重建）。
 */
export function useSessionEvents(session: string) {
  const queryClient = useQueryClient();
  const key = keys.session(session).events;
  const query = useQuery({
    queryKey: key,
    queryFn: async ({ signal }): Promise<SessionEventsData> => {
      const tail = await fetchEventTail(session, undefined, signal);
      if (tail.older !== undefined) return { events: tail.events, next: tail.next, older: tail.older, olderCost: tail.older_cost_usd };
      // 老 Gateway 不认 `last`：回的是从头的第一页，照旧往后翻完
      const events: WireEvent[] = [...tail.events];
      let { next: from, more } = tail;
      while (more) {
        const page = await fetchEventPage(session, from, signal);
        events.push(...page.events);
        from = page.next;
        more = page.more;
      }
      return { events, next: from, older: false };
    },
    // 离开再回来要重新补读：缓存里的事件在不看它的时候没有人在追加。
    gcTime: 0,
    staleTime: Infinity,
    retry: false,
  });

  const [delta, setDelta] = useState<Delta | null>(null);
  const [nestedCalls, setNestedCalls] = useState<Record<string, NestedCallView[]>>({});
  const [stream, setStream] = useState<StreamState>("connecting");
  const ready = query.isSuccess;

  useEffect(() => {
    if (!ready) return;
    // key 在 effect 里按 session 重算：外面那份每次渲染都是新数组，放进依赖会让每次渲染都断开重连
    // （onState 又触发渲染，形成每秒几百次的重连循环）。
    const key = keys.session(session).events;
    const side = sideRefresher(queryClient);
    const next = queryClient.getQueryData<{ next: number }>(key)?.next ?? 0;
    // 断开过又连上：可能是 Gateway 重启了。改动记录只活在 Gateway 进程里，重启前那几轮的卡片已经给不出对比，
    // 重取一次摘要，Gateway 不记得的轮次卡片就自己消失（只是网络抖了一下也重取，代价是一个请求）。
    let dropped = false;
    const stop = subscribeSession(session, {
      from: next,
      onState: (state) => {
        setStream(state);
        if (state === "reconnecting") dropped = true;
        else if (state === "open" && dropped) {
          dropped = false;
          void queryClient.invalidateQueries({ queryKey: keys.session(session).changes });
        }
      },
      onFrame: (frame) => {
        if (frame.event === "event") {
          const event = frame.data;
          queryClient.setQueryData<SessionEventsData>(key, (previous) => {
            if (!previous) return previous;
            const last = previous.events[previous.events.length - 1];
            if (last && event.seq <= last.seq) return previous;
            return { ...previous, events: [...previous.events, event], next: event.seq };
          });
          if (event.type === "message.assistant" || TERMINAL.test(event.type)) setDelta(null);
          if (event.type === "tool.result") {
            const data = event.data as { call_id?: string; body?: { result?: { calls?: unknown[] } } } | undefined;
            if (data?.call_id && Array.isArray(data.body?.result?.calls)) {
              const callId = data.call_id;
              setNestedCalls((current) => {
                if (!(callId in current)) return current;
                const next = { ...current };
                delete next[callId];
                return next;
              });
            }
          }
          if (TERMINAL.test(event.type)) {
            setNestedCalls({});
            void queryClient.invalidateQueries({ queryKey: keys.session(session).tree });
            if (event.run_id && event.type !== "run.abandoned") void mergeRunChanges(queryClient, session, event.run_id);
            // 这一轮记了 / 改了什么记忆：回执重取
            void queryClient.invalidateQueries({ queryKey: keys.session(session).memory });
          }
          // 对话列的最后一句话与状态：Run 的进展、用户发的话、投进对话的话（`line.reply`）、助手消息/成本更新都会改它
          const scope = sideScope(event.type);
          if (scope) side.schedule(scope);
        } else if (frame.event === "assistant_delta") {
          const piece = frame.data;
          const thinking = piece.thinking ?? "";
          setDelta((current) =>
            current && current.run === piece.run && current.round === piece.round
              ? { ...current, text: current.text + piece.text, thinking: current.thinking + thinking }
              : { run: piece.run, round: piece.round, text: piece.text, thinking },
          );
        } else if (frame.event === "nested_calls") {
          const { call, calls } = frame.data;
          setNestedCalls((current) => ({ ...current, [call]: calls as NestedCallView[] }));
        }
      },
    });
    return () => {
      stop();
      side.stop();
    };
  }, [session, ready, queryClient]);

  // 换会话时上一个会话的打字机残留清掉
  const current = useRef(session);
  useEffect(() => {
    if (current.current !== session) {
      current.current = session;
      setDelta(null);
      setNestedCalls({});
    }
  }, [session]);

  // 往前补一页：`beforeApply` 在写进缓存前同步调一次（对话页在这时记下滚动位置，补完后原地不动）
  const [older, setOlder] = useState<{ loading: boolean; error: unknown }>({ loading: false, error: null });
  const loadingOlder = useRef(false);
  const loadOlder = useCallback(
    async (beforeApply?: () => void) => {
      const key = keys.session(session).events;
      const before = queryClient.getQueryData<SessionEventsData>(key);
      const first = before?.events[0]?.seq;
      if (!before?.older || first === undefined || loadingOlder.current) return;
      loadingOlder.current = true;
      setOlder({ loading: true, error: null });
      try {
        const page = await fetchEventTail(session, first);
        beforeApply?.();
        queryClient.setQueryData<SessionEventsData>(key, (previous) =>
          previous && previous.events[0]?.seq === first
            ? { ...previous, events: [...page.events, ...previous.events], older: !!page.older, olderCost: page.older_cost_usd }
            : previous,
        );
        setOlder({ loading: false, error: null });
      } catch (error) {
        setOlder({ loading: false, error });
      } finally {
        loadingOlder.current = false;
      }
    },
    [session, queryClient],
  );

  const status: EventsStatus = query.isError ? "error" : query.isSuccess ? "ready" : "loading";
  return {
    events: query.data?.events,
    /** 前面还有更早的没取。 */
    hasOlder: !!query.data?.older,
    /** 没取的那部分已花（美元）；没有或未定价为 `undefined`。 */
    olderCost: query.data?.olderCost,
    olderLoading: older.loading,
    olderError: older.error,
    loadOlder,
    status,
    error: query.error,
    delta,
    nestedCalls,
    stream,
    reload: () => void query.refetch(),
  };
}

/**
 * 一个 bot 的建议只取一份（连处理过的，`all=true`）：对话里的建议卡要处理过的那几行，待处理卡片与 bot 面板只要
 * 待处理的，由 `select` 筛——不再同一个 bot 取两份。不给 `agent`（全部 bot）的照旧只取待处理的。
 */
const suggestions = (agent?: string) => ({
  queryKey: [...keys.suggestions, agent ?? "", agent ? "all" : "pending"],
  queryFn: () => fetchSuggestions(agent, !!agent),
});

const pendingOnly = (data: SuggestionListResponse): SuggestionListResponse => ({ ...data, suggestions: data.suggestions.filter((s) => s.status === "pending") });

/** 主对话一挂上就取：待处理卡片在正文末尾，等正文取完再取就晚了一个来回。 */
export function prefetchSuggestions(queryClient: QueryClient, agent: string) {
  void queryClient.prefetchQuery(suggestions(agent));
}

export function useSuggestions(agent?: string, all?: boolean) {
  return useQuery({
    ...suggestions(agent),
    select: all ? undefined : pendingOnly,
    // 待处理卡片、建议卡、bot 面板各订一份，主对话还预取过：不设的话每挂一处都重取一次
    staleTime: 5000,
    refetchInterval: 30_000,
  });
}

/** 这个会话下一轮用的模型（输入框的模型胶囊）；一轮进终态、bot 设置改了时随 `session` / `bots` 失效重取。旧 Gateway 没有：不显示。 */
export function useSessionModel(session: string | undefined) {
  return useQuery({
    queryKey: keys.session(session ?? "").model,
    queryFn: () => fetchSessionModel(session!),
    enabled: !!session,
    retry: false,
    staleTime: 10_000,
  });
}

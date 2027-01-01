import type {
  FileDiff,
  HealthResponse,
  ModelsResponse,
  RunChanges,
  SessionChanges,
  SessionListResponse,
  SessionSummary,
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
  searchSessions,
  fetchTree,
  fetchEvent,
} from "./actions";
import { get } from "./http";
import { keepEvents, readKeptEvents } from "./device-store";
import { mergeTail, type SessionEventsData } from "./event-window";
import { takeBootEvents, takeFirstEvents } from "./first-screen";
import { keys } from "./keys";
import type { NestedCallView } from "@komo/protocol";
import { globalLive } from "./global-stream";
import { sharedRefresher } from "./refresher";
import { nestedFinished, SIDE_TOOL, sideScope } from "./side-scope";
import { subscribeSession, type StreamState } from "./sse";
import type { SessionTree } from "./types";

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

/** 取不到时隔这么久再试。 */
const RETRY_MS = 3000;

export function useHealth() {
  // 连不上时 3 秒探一次，Gateway 回来后马上知道
  return useQuery({
    queryKey: keys.health,
    queryFn: fetchHealth,
    retry: false,
    // 不设的话每挂上一次就重取一次
    staleTime: 30_000,
    refetchInterval: (query) => (query.state.status === "error" ? RETRY_MS : false),
    refetchOnWindowFocus: (query) => query.state.status === "error" && "always",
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
      poll && !globalLive() && query.state.data?.pages.some((page) => page.sessions.some(sessionUnfinished)) ? LIVE_POLL_MS : false,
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
  return useQuery({ queryKey: keys.interventions, queryFn: fetchInterventions, refetchInterval: () => (globalLive() ? false : 30_000), retry: false });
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

/** 正文停下来多久后存一份到这台设备上。 */
const KEEP_AFTER_MS = 3000;

/**
 * 一个会话的正文：这台设备上存着上次那份就先显示它；同时取尾部一页（`GET /v1/sessions/{id}/events?last=`），再从 `next` 接 SSE 直播；
 * 更早的由 `loadOlder` 按 `before` 往前一页页补（对话页往上滚到顶时调）。到达的事件按 seq 去重后写进同一份
 * Query 缓存，界面从事件 fold 出正文（刷新即重建）。
 */
export function useSessionEvents(session: string) {
  const queryClient = useQueryClient();
  const key = keys.session(session).events;
  const query = useQuery({
    queryKey: key,
    queryFn: async ({ signal }): Promise<SessionEventsData> => {
      const fetched = takeFirstEvents(session).then((first) => first ?? fetchEventTail(session, undefined, signal));
      const held = () => queryClient.getQueryData<SessionEventsData>(key);
      if (!held()) {
        const reading = readKeptEvents(session);
        const kept = await Promise.race([reading, fetched.then(() => undefined, () => reading)]);
        if (kept && !signal.aborted) queryClient.setQueryData(key, kept);
      }
      const tail = await fetched;
      if (tail.older !== undefined) return mergeTail(held(), { events: tail.events, next: tail.next, older: tail.older, olderCost: tail.older_cost_usd });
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
    initialData: () => takeBootEvents(session),
    // 离开再回来要重新补读：缓存里的事件在不看它的时候没有人在追加。
    gcTime: 0,
    staleTime: Infinity,
    retry: false,
    // 显示着存下的那份、新的没取到：不报错，接着试
    refetchInterval: (query) => (query.state.status === "error" && query.state.data ? RETRY_MS : false),
  });

  const [delta, setDelta] = useState<Delta | null>(null);
  const [nestedCalls, setNestedCalls] = useState<Record<string, NestedCallView[]>>({});
  const leaving = useRef<() => void>(undefined);
  const [stream, setStream] = useState<StreamState>("connecting");
  // 存下的那份不接事件流：离上次可能隔了很多，先取回最新的一截再接
  const ready = query.isSuccess && !query.isFetching;

  useEffect(() => {
    if (!ready) return;
    // key 在 effect 里按 session 重算：外面那份每次渲染都是新数组，放进依赖会让每次渲染都断开重连
    // （onState 又触发渲染，形成每秒几百次的重连循环）。
    const key = keys.session(session).events;
    const side = sharedRefresher(queryClient);
    // 每个外层调用里已经做完的子调用：子调用一做完（比如脚本里刚有一条 bash 转后台）就按工具一档重取
    const finished = new Map<string, Set<string>>();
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
            finished.clear();
            void queryClient.invalidateQueries({ queryKey: keys.session(session).tree });
            if (event.run_id && event.type !== "run.abandoned") void mergeRunChanges(queryClient, session, event.run_id);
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
          let seen = finished.get(call);
          if (!seen) finished.set(call, (seen = new Set()));
          if (nestedFinished(seen, calls)) side.schedule(SIDE_TOOL);
        }
      },
    });
    return () => {
      stop();
    };
  }, [session, ready, queryClient]);

  // 新内容停下来就存一份；退到后台、离开这段对话时马上存
  const data = query.data;
  useEffect(() => {
    if (!ready || !data) return;
    let kept = false;
    const keep = () => {
      if (kept) return;
      kept = true;
      void keepEvents(session, data);
    };
    const timer = setTimeout(keep, KEEP_AFTER_MS);
    const onHidden = () => document.visibilityState === "hidden" && keep();
    document.addEventListener("visibilitychange", onHidden);
    leaving.current = keep;
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onHidden);
    };
  }, [session, ready, data]);
  useEffect(() => () => leaving.current?.(), [session]);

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

  const status: EventsStatus = query.data ? "ready" : query.isError ? "error" : "loading";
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
    /** 显示着存下的那份、新的还没取到，和断线重连一样算。 */
    stream: query.data && !ready ? ("reconnecting" as const) : stream,
    reload: () => void query.refetch(),
  };
}

/**
 * 一条完整事件（不瘦身）：lean 页里截短、去掉的正文展开时按需取（`GET /v1/sessions/{id}/events/{event}`）。
 * 事件写下就不再变，取一次一直用；不在 `keys.session(id)` 底下，会话级的失效不会把它重取一遍。
 */
export function useFullEvent(session: string | undefined, event: string | undefined) {
  return useQuery({
    queryKey: ["event", session ?? "", event ?? ""],
    queryFn: () => fetchEvent(session!, event!),
    enabled: !!session && !!event,
    staleTime: Infinity,
    retry: false,
  });
}

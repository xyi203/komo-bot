import type { ActivityResponse, SessionSummary, WorkerDetailResponse } from "@komo/protocol";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { fetchSessionSummary } from "./actions";
import { get } from "./http";
import { keys } from "./keys";

const enc = encodeURIComponent;
const LIVE_POLL_MS = 5000;
const IDLE_POLL_MS = 15_000;

export const fetchActivity = (bot?: string, doneLimit?: number, doneCursor?: string) =>
  get<ActivityResponse>("/v1/activity", { bot, done_limit: doneLimit, done_cursor: doneCursor });
export const fetchWorkerDetail = (id: string) => get<WorkerDetailResponse>(`/v1/workers/${enc(id)}`);

/** 动态页聚合数据（`GET /v1/activity`）：有在跑 / 在等的工作时 5 秒重取，否则 15 秒。 */
export function useActivity(bot?: string, pageSize = 8) {
  return useInfiniteQuery({
    queryKey: [...keys.activityOf(bot), pageSize],
    queryFn: ({ pageParam }) => fetchActivity(bot, pageSize, pageParam),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.done.next_cursor,
    select: ({ pages }) => ({
      ...pages[0],
      done: {
        total: pages[0].done.total,
        next_cursor: pages.at(-1)?.done.next_cursor,
        items: pages.flatMap((page) => page.done.items),
        workers: pages.flatMap((page) => page.done.workers),
        monitors: pages.flatMap((page) => page.done.monitors),
        cron_runs: pages.flatMap((page) => page.done.cron_runs),
      },
    }),
    staleTime: LIVE_POLL_MS,
    refetchInterval: (query) => {
      if (globalLive()) return false;
      // 展开历史后不逐页轮询。追踪标签独立保留一页，继续实时刷新。
      if ((query.state.data?.pages.length ?? 0) > 1) return false;
      const data = query.state.data?.pages[0];
      const live = data
        && (data.tracked.workers.length > 0
          || data.tracked.monitors.length > 0
          || data.tracked.items.some((row) => row.attached_live || row.status.display === "in_progress"));
      return live ? LIVE_POLL_MS : IDLE_POLL_MS;
    },
    retry: false,
  });
}

/** 单个会话的摘要（`GET /v1/sessions/{id}`）：监听详情看挂它的会话是对话还是 worker，worker 详情查不到时看它是不是对话。 */
export function useSessionSummary(id: string | undefined, enabled = true) {
  return useQuery<SessionSummary>({
    queryKey: keys.sessions.detail(id ?? ""),
    queryFn: () => fetchSessionSummary(id ?? ""),
    enabled: !!id && enabled,
    staleTime: 30_000,
    retry: false,
  });
}

/** 单个 worker 详情（`GET /v1/workers/{id}`）：支持 session ID 与短号，含已自动归档的 worker。 */
export function useWorkerDetail(id: string) {
  return useQuery({
    queryKey: keys.worker(id),
    queryFn: () => fetchWorkerDetail(id),
    staleTime: LIVE_POLL_MS,
    refetchInterval: (query) => {
      if (globalLive()) return false;
      const state = query.state.data?.task.state;
      return state === "running" || state === "waiting" ? LIVE_POLL_MS : IDLE_POLL_MS;
    },
    retry: false,
  });
}

import type { ActivityResponse, WorkerDetailResponse } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { get } from "./http";
import { keys } from "./keys";

const enc = encodeURIComponent;
const LIVE_POLL_MS = 5000;
const IDLE_POLL_MS = 15_000;

export const fetchActivity = (bot?: string) => get<ActivityResponse>("/v1/activity", bot ? { bot } : undefined);
export const fetchWorkerDetail = (id: string) => get<WorkerDetailResponse>(`/v1/workers/${enc(id)}`);

/** 动态页聚合数据（`GET /v1/activity`）：有在跑 / 在等的工作时 5 秒重取，否则 15 秒。 */
export function useActivity(bot?: string) {
  return useQuery({
    queryKey: keys.activityOf(bot),
    queryFn: () => fetchActivity(bot),
    staleTime: LIVE_POLL_MS,
    refetchInterval: (query) => {
      if (globalLive()) return false;
      const data = query.state.data;
      const live = data
        && (data.tracked.workers.length > 0
          || data.tracked.monitors.length > 0
          || data.tracked.items.some((row) => row.attached_live || row.status.display === "in_progress"));
      return live ? LIVE_POLL_MS : IDLE_POLL_MS;
    },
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

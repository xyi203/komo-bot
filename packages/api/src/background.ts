import type { RunReceiptsResponse, RunRecordsResponse } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { get } from "./http";
import { keys } from "./keys";

// 后台工作进对话（docs/redesign-product.md §4.2、§5）：运行记录（看不见的后台会话）与每轮的回执（派出 worker、建定时）。

const enc = encodeURIComponent;

/** 看不见的后台会话（定时运行、主动看看、watchdog），最新的在前。 */
export const fetchRunRecords = (agent?: string, limit?: number) => get<RunRecordsResponse>("/v1/run-records", { agent, limit });
/** 一段对话里各轮的回执：派出 worker、建定时；worker 带它此刻在任务清单里的样子。 */
export const fetchRunReceipts = (session: string) => get<RunReceiptsResponse>(`/v1/sessions/${enc(session)}/receipts`);

export function useRunRecords(agent: string) {
  return useQuery({
    queryKey: keys.runRecords(agent),
    queryFn: () => fetchRunRecords(agent, 100),
    refetchInterval: (query) => (query.state.data?.runs.some((run) => run.running) ? 5000 : 30_000),
    retry: false,
  });
}

/** 有在跑的 worker 时 5 秒一次（交回后回执行要原地变成交回卡），否则 30 秒。 */
export function useRunReceipts(session: string | undefined) {
  return useQuery({
    queryKey: keys.runReceipts(session ?? ""),
    queryFn: () => fetchRunReceipts(session!),
    enabled: !!session,
    refetchInterval: (query) => (query.state.data?.receipts.some((r) => r.task?.state === "running") ? 5000 : 30_000),
    retry: false,
  });
}


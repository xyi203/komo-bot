import type { RunReceiptsResponse, RunRecordsResponse } from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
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
    refetchInterval: (query) => (globalLive() ? false : query.state.data?.runs.some((run) => run.running) ? 5000 : 30_000),
    retry: false,
  });
}

const runReceipts = (session: string) => ({ queryKey: keys.runReceipts(session), queryFn: () => fetchRunReceipts(session) });

/** 对话页一挂上就取：回执挂在各轮下面，等正文取完再取就晚了一个来回。 */
export function prefetchRunReceipts(queryClient: QueryClient, session: string) {
  void queryClient.prefetchQuery(runReceipts(session));
}

/** 有在跑的 worker 时 5 秒一次（worker 的状态变了，对话页要重取会话列表），否则 30 秒。 */
export function useRunReceipts(session: string | undefined) {
  return useQuery({
    ...runReceipts(session ?? ""),
    enabled: !!session,
    // 每一轮各订一份、对话页还预取过：不设的话每挂一处都重取一次
    staleTime: 5000,
    // 全局事件只在一轮开始、结束时来，worker 做到哪一步要自己问，所以有在跑的就一直 5 秒一次
    refetchInterval: (query) => (query.state.data?.receipts.some((r) => r.task?.state === "running") ? 5000 : globalLive() ? false : 30_000),
    retry: false,
  });
}


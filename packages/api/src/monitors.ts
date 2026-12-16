import type { MonitorListResponse, MonitorSummary } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { get, post } from "./http";
import { keys } from "./keys";

/** `GET /v1/monitors`：监听与转后台的 `bash` 命令；`all` 带上已结束的（登记里留着的最近几十条）。 */
export const fetchMonitors = (all = false) => get<MonitorListResponse>("/v1/monitors", { all: all || undefined });

export const stopMonitor = (handle: string) => post<MonitorSummary>(`/v1/monitors/${encodeURIComponent(handle)}/stop`);

/**
 * 有还在跑的就 4 秒取一次（结束了才看得到），否则 15 秒：转后台不走会话的事件流，只能取。`idlePoll = false`：没有在跑的就
 * 不定时取，新挂的监听随挂它的那个工具调用做完（`tool.result`、子调用完成）失效重取（对话页的「等待中」只看这段对话自己的）。
 */
export function useMonitors(all = false, enabled = true, idlePoll = true) {
  return useQuery({
    queryKey: all ? keys.monitorsAll : keys.monitors,
    queryFn: () => fetchMonitors(all),
    select: (data) => data.monitors,
    refetchInterval: (query) => (globalLive() ? false : query.state.data?.monitors.some((x) => x.state !== "ended") ? 4000 : idlePoll ? 15_000 : false),
    enabled,
    retry: false,
  });
}

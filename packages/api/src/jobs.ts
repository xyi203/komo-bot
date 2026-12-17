import type { JobListResponse, JobSummary } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { get, post } from "./http";
import { keys } from "./keys";

/** `GET /v1/bg`：转后台的 `bash` 命令与让出的 codemode 脚本；`all` 带上已结束的（登记里留着的最近几十条）。 */
export const fetchJobs = (all = false) => get<JobListResponse>("/v1/bg", { all: all || undefined });

export const stopJob = (handle: string) => post<JobSummary>(`/v1/bg/${encodeURIComponent(handle)}/stop`);

/**
 * 有还在跑的就 4 秒取一次（结束了才看得到），否则 15 秒：转后台不走会话的事件流，只能取。`idlePoll = false`：没有在跑的就
 * 不定时取，新转后台的作业随挂它的那个工具调用做完（`tool.result`、子调用完成）失效重取（对话页的「等待中」只看这段对话自己的）。
 */
export function useJobs(all = false, enabled = true, idlePoll = true) {
  return useQuery({
    queryKey: all ? keys.jobsAll : keys.jobs,
    queryFn: () => fetchJobs(all),
    select: (data) => data.jobs,
    refetchInterval: (query) => (globalLive() ? false : query.state.data?.jobs.some((x) => x.state !== "ended") ? 4000 : idlePoll ? 15_000 : false),
    enabled,
    retry: false,
  });
}

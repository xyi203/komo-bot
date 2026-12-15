import type {
  MatterActionRequest,
  MatterAddRequest,
  MatterDetail,
  MatterAnswerRequest,
  MatterListResponse,
  MatterNoteReply,
  MatterNoteRequest,
  MatterRunsResponse,
  ScheduleSpec,
  ItemAssignRequest,
} from "@komo/protocol";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { get, post } from "./http";
import { keys } from "./keys";

// 目标（与没有终点的目标，即领域）：docs/web.md §12。线上形状全部来自 `@komo/protocol`。
// 定时是目标的一项配置（docs/redesign.md P8），没有独立的接口：设置 / 去掉 / 立即跑都是目标的动词。

const enc = encodeURIComponent;

export const fetchMatters = (all = false) => get<MatterListResponse>("/v1/matters", { all: all || undefined });

/** 一个目标的详情：带定时、绑定的支线、监听、活动与为它记的记忆（`overview`）。 */
export const fetchMatter = (id: string) => get<MatterDetail>(`/v1/matters/${enc(id)}`);

/** 定时的运行历史一页（新的在前）；`before` 是上一页的 `next_before`。 */
export const fetchMatterRuns = (id: string, before?: string, limit?: number) =>
  get<MatterRunsResponse>(`/v1/matters/${enc(id)}/runs`, { before, limit });

/** 新建一个目标；带 `schedule` 就同时给它一个定时。 */
export const addMatter = (body: MatterAddRequest) => post<MatterDetail>("/v1/matters", body);

/** 目标的动作：`done` / `drop` / `retire` / `reopen` / `park` / `next` / `wait` / `resume` / `edit` / `link` / `unlink` / `schedule` / `unschedule` / `run`。 */
export const actMatter = (id: string, action: string, body: MatterActionRequest) =>
  post<MatterDetail>(`/v1/matters/${enc(id)}/${action}`, body);

/** 给目标记一条评论（操作者写的备注）。 */
export const addMatterNote = (id: string, body: MatterNoteRequest) => post<MatterNoteReply>(`/v1/matters/${enc(id)}/note`, body);

/** 答复一个问题（只有人这一侧能调）：选项原文，或另写的一段话；答复会唤醒提问的会话。 */
export const answerMatter = (id: string, body: MatterAnswerRequest) => post<MatterNoteReply>(`/v1/matters/${enc(id)}/answer`, body);

/** 换负责人（docs/redesign-bots.md §4）：`owner` 收回给用户（不唤醒）；bot 的名字或 id 会给它发一条带事项的交接并唤醒它。 */
export const assignMatter = (id: string, body: ItemAssignRequest) => post<void>(`/v1/matters/${enc(id)}/assignee`, body);

/** 设置或修改定时：给出的字段才改；还没有定时时要给全（表达式、时区）。 */
export const scheduleMatter = (id: string, schedule: ScheduleSpec) => actMatter(id, "schedule", { schedule });



/** 目标清单：⌘K 与记忆页要 `all`；`enabled` 假则不取。 */
export function useMatters(all = false, enabled = true) {
  return useQuery({
    queryKey: all ? keys.mattersAll : keys.matters,
    queryFn: () => fetchMatters(all),
    select: (data) => data.matters,
    enabled,
    retry: false,
  });
}

/** 目标页要拿 Gateway 的 `today` 算超期、要 `schedules` 写下一次时间，所以要整份响应（与 `useMatters(true)` 同一份缓存）。 */
export function useMatterList() {
  return useQuery({ queryKey: keys.mattersAll, queryFn: () => fetchMatters(true), retry: false });
}

/** 一个目标的详情。活动里有在跑的或在等你的就 5 秒取一次：定时运行的进展不走任何会话的事件流。 */
export function useMatter(id: string) {
  return useQuery({
    queryKey: keys.matter(id),
    queryFn: () => fetchMatter(id),
    refetchInterval: (query) => {
      if (globalLive()) return false;
      const overview = query.state.data?.overview;
      return overview?.activity?.some((item) => item.task.state === "running" || item.waiting)
        || overview?.monitors?.some((monitor) => monitor.state !== "ended") ? 5000 : false;
    },
    retry: false,
  });
}

/** 运行历史一页 20 条，滚到底再取下一页。弹层打开时才取（`enabled`）。 */
export function useMatterRuns(id: string, enabled: boolean) {
  return useInfiniteQuery({
    queryKey: keys.matterRuns(id),
    queryFn: ({ pageParam }) => fetchMatterRuns(id, pageParam, 20),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_before ?? undefined,
    enabled,
    retry: false,
  });
}

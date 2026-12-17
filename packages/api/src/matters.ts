import type {
  MatterActionRequest,
  MatterAddRequest,
  MatterDetail,
  MatterAnswerRequest,
  MatterListResponse,
  MatterNoteReply,
  MatterNoteRequest,
  ItemAssignRequest,
} from "@komo/protocol";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { globalLive } from "./global-stream";
import { get, post } from "./http";
import { keys } from "./keys";

// Item（docs/slim.md §6）：线上形状全部来自 `@komo/protocol`。定时归 Automation，不在这里。

const enc = encodeURIComponent;

export const fetchMatters = (all = false) => get<MatterListResponse>("/v1/matters", { all: all || undefined });

/** 一个 Item 的详情：带绑定的支线、活动、评论（`overview`）与关联的 automation。 */
export const fetchMatter = (id: string) => get<MatterDetail>(`/v1/matters/${enc(id)}`);

/** 新建一个 Item。 */
export const addMatter = (body: MatterAddRequest) => post<MatterDetail>("/v1/matters", body);

/** Item 的动作：`set` / `done` / `cancel` / `link`。 */
export const actMatter = (id: string, action: string, body: MatterActionRequest) =>
  post<MatterDetail>(`/v1/matters/${enc(id)}/${action}`, body);

/** 给目标记一条评论（操作者写的备注）。 */
export const addMatterNote = (id: string, body: MatterNoteRequest) => post<MatterNoteReply>(`/v1/matters/${enc(id)}/note`, body);

/** 答复一个问题（只有人这一侧能调）：选项原文，或另写的一段话；答复会唤醒提问的会话。 */
export const answerMatter = (id: string, body: MatterAnswerRequest) => post<MatterNoteReply>(`/v1/matters/${enc(id)}/answer`, body);

/** 换负责人（docs/redesign-bots.md §4）：`owner` 收回给用户（不唤醒）；bot 的名字或 id 会给它发一条带事项的交接并唤醒它。 */
export const assignMatter = (id: string, body: ItemAssignRequest) => post<void>(`/v1/matters/${enc(id)}/assignee`, body);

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

/** 要整份响应（带 `attention` 与 `asks`，与 `useMatters(true)` 同一份缓存）。 */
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
      return overview?.activity?.some((item) => item.task.state === "running" || item.waiting) ? 5000 : false;
    },
    retry: false,
  });
}


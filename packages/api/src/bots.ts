import type {
  BotActivity,
  BotCreateRequest,
  BotDetail,
  BotFilesResponse,
  BotListResponse,
  BotMemoryEdit,
  BotRow,
  BotUpdateRequest,
  MemoryRecallResponse,
} from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { get, post, put } from "./http";
import { keys } from "./keys";

// bot = Agent（docs/lean.md §9.7）：列表与状态、新建、设置，以及每个 bot 的 SOUL.md / MEMORY.md 与按 bot 搜 Hindsight。

const enc = encodeURIComponent;

export const fetchBots = () => get<BotListResponse>("/v1/bots");
export const createBot = (body: BotCreateRequest) => post<BotRow>("/v1/bots", body);
export const fetchBot = (id: string) => get<BotDetail>(`/v1/bots/${enc(id)}`);
export const updateBot = (id: string, body: BotUpdateRequest) => put<BotDetail>(`/v1/bots/${enc(id)}`, body);
export const fetchBotActivity = (id: string) => get<BotActivity>(`/v1/bots/${enc(id)}/activity`);
export const fetchBotFiles = (id: string) => get<BotFilesResponse>(`/v1/bots/${enc(id)}/files`);
export const putBotSoul = (id: string, text: string) => put<BotFilesResponse>(`/v1/bots/${enc(id)}/soul`, { text });
/** 改 MEMORY.md：加一行、忘掉一行、换一行。删与换走 `komo memory forget` 的语义，原行进 archive。 */
export const editBotMemory = (id: string, edit: BotMemoryEdit) => post<BotFilesResponse>(`/v1/bots/${enc(id)}/memory`, edit);
/** 按这个 bot 搜 Hindsight：只看这个 bot 自己召回得到的作用域。 */
export const recallForBot = (id: string, query: string, limit: number, signal?: AbortSignal) =>
  post<MemoryRecallResponse>("/v1/memory/recall", { query, limit, agent: id }, signal);

const LIVE_POLL_MS = 4000;
const IDLE_POLL_MS = 15_000;

/**
 * bot 列表（`GET /v1/bots`）。当前打开的会话的事件流有变化时由 `useSessionEvents` 让它失效重取；
 * 别的 bot 的变化（在等你、在跑）靠轮询：有在跑的 4 秒一次，否则 15 秒。
 */
export function useBots() {
  return useQuery({
    queryKey: keys.bots,
    queryFn: fetchBots,
    refetchInterval: (query) => (query.state.data?.bots.some((bot) => bot.running) ? LIVE_POLL_MS : IDLE_POLL_MS),
  });
}

/** 启动时与 `/auth/me` 同时取 bot 列表：登录守卫一放行，默认 bot 的主对话就能直接发它的请求，少等一个来回。 */
export function prefetchBots(queryClient: QueryClient) {
  void queryClient.prefetchQuery({ queryKey: keys.bots, queryFn: fetchBots });
}

/** 设置页读的：一个 bot 的定义与主动看看、Tidy-up 的现状。 */
export function useBot(id: string) {
  return useQuery({ queryKey: keys.bot(id), queryFn: () => fetchBot(id), retry: false });
}

/** 活动面板里归这个 bot 的几块；有在跑的 worker 时 5 秒一次，否则 15 秒。 */
export function useBotActivity(id: string) {
  return useQuery({
    queryKey: keys.botActivity(id),
    queryFn: () => fetchBotActivity(id),
    refetchInterval: (query) => (query.state.data?.workers.some((worker) => worker.state === "running") ? 5000 : IDLE_POLL_MS),
    retry: false,
  });
}

export function useBotFiles(id: string) {
  return useQuery({ queryKey: keys.botFiles(id), queryFn: () => fetchBotFiles(id), retry: false });
}

/** 按这个 bot 搜 Hindsight：关键词非空才查，结果按 bot 与关键词缓存。连不上时 Gateway 回 `memory_unavailable`，由调用方显示。 */
export function useBotRecall(id: string, query: string) {
  return useQuery({
    queryKey: keys.botRecall(id, query),
    queryFn: ({ signal }) => recallForBot(id, query, 20, signal),
    enabled: query !== "",
    retry: false,
    staleTime: 15_000,
  });
}

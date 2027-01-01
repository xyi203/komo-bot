import type {
  BotActivity,
  BotCreateRequest,
  BotDetail,
  BotListResponse,
  BotMessagesResponse,
  BotReferencesResponse,
  BotRow,
  BotSkillPutRequest,
  BotSkillsResponse,
  BotUpdateRequest,
  DocumentPutRequest,
  DocumentView,
  MemoryRecallResponse,
  QueuedInputs,
  TaskListResponse,
} from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { boot, firstScreen } from "./first-screen";
import { del, get, post, put, request } from "./http";
import { globalLive } from "./global-stream";
import { keys } from "./keys";
import { withDisplayName } from "./bot-name";

// bot = Agent（docs/lean.md §9.7）：列表与状态、新建、设置，以及按 bot 搜 Hindsight。

const enc = encodeURIComponent;

const named = (list: BotListResponse): BotListResponse => ({ ...list, bots: list.bots.map(withDisplayName) });
export const fetchBots = async () => named(await get<BotListResponse>("/v1/bots"));
export const createBot = (body: BotCreateRequest) => post<BotRow>("/v1/bots", body);
export const fetchBot = async (id: string) => withDisplayName(await get<BotDetail>(`/v1/bots/${enc(id)}`));
export const updateBot = (id: string, body: BotUpdateRequest) => put<BotDetail>(`/v1/bots/${enc(id)}`, body);
/** 软删：目录移走、名下会话逻辑删除；默认 bot 与还有在跑工作的 bot 回 409。 */
export const deleteBot = (id: string) => del<void>(`/v1/bots/${enc(id)}`);
export const fetchBotActivity = (id: string) => get<BotActivity>(`/v1/bots/${enc(id)}/activity`);
/** 这个 bot 名下已归档的 worker（侧栏「已归档」组；删除了的不列），最近的在前。 */
export const fetchArchivedWorkers = (id: string) => get<TaskListResponse>(`/v1/bots/${enc(id)}/archived-workers`);
/** 这个 bot 和别的 bot 的往来（收的与发的、用户转给它的），新的在前（docs/redesign-bots.md §3）。 */
export const fetchBotMessages = (id: string, limit?: number) => get<BotMessagesResponse>(`/v1/bots/${enc(id)}/messages`, { limit });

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
    // 启动时预取过（`prefetchBots`）：不设的话挂载时又取一遍
    staleTime: LIVE_POLL_MS,
    refetchInterval: (query) =>
      query.state.status === "error" ? LIVE_POLL_MS : globalLive() ? false : query.state.data?.bots.some((bot) => bot.running) ? LIVE_POLL_MS : IDLE_POLL_MS,
    refetchOnWindowFocus: (query) => query.state.status === "error" && "always",
  });
}

/** 启动时与 `/auth/me` 同时取 bot 列表：登录守卫一放行，默认 bot 的主对话就能直接发它的请求，少等一个来回。 */
export function prefetchBots(queryClient: QueryClient) {
  void queryClient.prefetchQuery({
    queryKey: keys.bots,
    queryFn: async () => {
      const bots = (await firstScreen())?.bots;
      return bots ? named(bots) : fetchBots();
    },
  });
}

/** 首屏由服务端画好时，画它用的登录状态和 bot 列表：服务端渲染前、网页接手前各放一次。 */
export function seedFirstScreen(queryClient: QueryClient) {
  const screen = boot()?.screen;
  if (!screen) return;
  queryClient.setQueryData(keys.authMe, screen.me);
  if (screen.bots) queryClient.setQueryData(keys.bots, named(screen.bots));
}

/** 设置页读的：一个 bot 的定义与主动看看、Tidy-up 的现状。 */
export function useBot(id: string) {
  return useQuery({ queryKey: keys.bot(id), queryFn: () => fetchBot(id), retry: false });
}

const rulesPath = (id: string) => `/v1/bots/${enc(id)}/documents/SOUL.md`;

/** 规则：这个 bot 的 `SOUL.md`（它是谁、怎么做事）。还没有时 `revision` 是 0、正文是空的。 */
export function useBotRules(id: string) {
  return useQuery({ queryKey: keys.botRules(id), queryFn: () => get<DocumentView>(rulesPath(id)), retry: false });
}

export async function putBotRules(queryClient: QueryClient, id: string, body: DocumentPutRequest) {
  queryClient.setQueryData(keys.botRules(id), await put<DocumentView>(rulesPath(id), body));
}

const skillPath = (id: string, name = "") => `/v1/bots/${enc(id)}/skills${name && `/${enc(name)}`}`;
const referencePath = (id: string, name = "") => `/v1/bots/${enc(id)}/references${name && `/${enc(name)}`}`;

/** 只给这个 bot 的技能（共用的是 `useSkills`）。 */
export function useBotSkills(id: string) {
  return useQuery({ queryKey: keys.botSkills(id), queryFn: () => get<BotSkillsResponse>(skillPath(id)), retry: false });
}

export async function putBotSkill(queryClient: QueryClient, id: string, name: string, body: BotSkillPutRequest) {
  queryClient.setQueryData(keys.botSkills(id), await put<BotSkillsResponse>(skillPath(id, name), body));
}

export async function deleteBotSkill(queryClient: QueryClient, id: string, name: string) {
  queryClient.setQueryData(keys.botSkills(id), await del<BotSkillsResponse>(skillPath(id, name)));
}

/** 用户给这个 bot 的参考资料。 */
export function useBotReferences(id: string) {
  return useQuery({ queryKey: keys.botReferences(id), queryFn: () => get<BotReferencesResponse>(referencePath(id)), retry: false });
}

export async function putBotReference(queryClient: QueryClient, id: string, file: File) {
  queryClient.setQueryData(keys.botReferences(id), await request<BotReferencesResponse>("PUT", referencePath(id, file.name), { raw: file }));
}

export async function deleteBotReference(queryClient: QueryClient, id: string, name: string) {
  queryClient.setQueryData(keys.botReferences(id), await del<BotReferencesResponse>(referencePath(id, name)));
}

/** 活动面板里归这个 bot 的几块；有在跑的 worker 时 5 秒一次，否则 15 秒。 */
export function useBotActivity(id: string) {
  return useQuery({
    queryKey: keys.botActivity(id),
    queryFn: () => fetchBotActivity(id),
    // 侧栏、bot 面板、主对话末尾的待处理卡片各订一份：不设的话后挂上的每一处都重取一次
    staleTime: 5000,
    refetchInterval: (query) => (globalLive() ? false : query.state.data?.workers.some((worker) => worker.state === "running") ? 5000 : IDLE_POLL_MS),
    retry: false,
  });
}

/** 已归档的 worker：不轮询，归档 / 删除 / 取消归档后随 `bots` 前缀失效重取。老 Gateway 没有这个接口：当作没有。 */
export function useArchivedWorkers(id: string, enabled = true) {
  return useQuery({ queryKey: keys.botArchivedWorkers(id), queryFn: () => fetchArchivedWorkers(id), enabled, retry: false, staleTime: 30_000 });
}

/** bot 面板「最近往来」：展开时才取，15 秒一次。 */
export function useBotMessages(id: string, enabled: boolean) {
  return useQuery({ queryKey: keys.botMessages(id), queryFn: () => fetchBotMessages(id), enabled, refetchInterval: IDLE_POLL_MS, retry: false });
}

export const fetchQueuedInputs = (session: string) => get<QueuedInputs>(`/v1/sessions/${enc(session)}/queue`);

/**
 * 还在排队的用户输入的原话（刷新后、别的设备发的排队消息显示成气泡用）。`runs` 是正文里只有排队、还没有话的
 * 那几轮：有才取，变了（新排上一条、有一条轮到了）就重取。老 Gateway 没有这个接口：当作没有，界面退回「N 条在排队」。
 */
export function useQueuedInputs(session: string | undefined, runs: readonly string[]) {
  return useQuery({
    queryKey: [...keys.session(session ?? "").queue, runs.join(",")],
    queryFn: () => fetchQueuedInputs(session!),
    enabled: !!session && runs.length > 0,
    retry: false,
  });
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

import type {
  BotActivity,
  BotCreateRequest,
  BotDetail,
  BotListResponse,
  BotMessagesResponse,
  BotMemoryEdit,
  BotRow,
  BotUpdateRequest,
  DocumentListResponse,
  DocumentPutRequest,
  DocumentRestoreRequest,
  DocumentRevisionsResponse,
  DocumentView,
  MemoryChangesResponse,
  MemoryRecallResponse,
  QueuedInputs,
  TaskListResponse,
} from "@komo/protocol";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { del, get, post, put } from "./http";
import { globalLive } from "./global-stream";
import { keys } from "./keys";
import { mergeMemoryChanges } from "./memory-merge";
import { withDisplayName } from "./bot-name";

// bot = Agent（docs/lean.md §9.7）：列表与状态、新建、设置，每个 bot 的文档（SOUL.md / MEMORY.md / 主题，
// docs/memory-redesign.md §10）、共享记忆（「关于用户」），以及按 bot 搜 Hindsight。

const enc = encodeURIComponent;

export const fetchBots = async (): Promise<BotListResponse> => {
  const list = await get<BotListResponse>("/v1/bots");
  return { ...list, bots: list.bots.map(withDisplayName) };
};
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

/** 文档归谁：某个 bot，或共享记忆（「关于用户」，所有 bot 共用）。 */
export type DocOwner = { bot: string } | "shared";
/** Query key 里的归属：bot 的 uuid，或 `shared`。 */
export const ownerKey = (owner: DocOwner) => (owner === "shared" ? "shared" : owner.bot);
const docBase = (owner: DocOwner) => (owner === "shared" ? "/v1/shared" : `/v1/bots/${enc(owner.bot)}`);
// 文档路径里的 `/`（`memory/x.md`）原样留着：Gateway 用通配段收
const docPath = (path: string) => path.split("/").map(enc).join("/");

export const fetchDocuments = (owner: DocOwner) => get<DocumentListResponse>(`${docBase(owner)}/documents`);
export const fetchDocument = (owner: DocOwner, path: string, revision?: number) =>
  get<DocumentView>(`${docBase(owner)}/documents/${docPath(path)}${revision === undefined ? "" : `?revision=${revision}`}`);
export const fetchRevisions = (owner: DocOwner, path: string) => get<DocumentRevisionsResponse>(`${docBase(owner)}/documents/${docPath(path)}/revisions`);
/** 整份写（SOUL.md、MEMORY.md、主题）；带 `expected` 时之后被改过就 409。 */
export const putDocument = (owner: DocOwner, path: string, body: DocumentPutRequest) => put<DocumentView>(`${docBase(owner)}/documents/${docPath(path)}`, body);
/** 把某一版存成新的一版。 */
export const restoreDocument = (owner: DocOwner, path: string, body: DocumentRestoreRequest) =>
  post<DocumentView>(`${docBase(owner)}/documents/${docPath(path)}/restore`, body);
/** 改 MEMORY.md：加一行、忘掉一行、换一行、撤销回执里的一条。删与换的原行进 archive。 */
export const editMemory = (owner: DocOwner, edit: BotMemoryEdit) => post<DocumentView>(`${docBase(owner)}/memory`, edit);
/** 一个会话里每一轮改了哪些记忆（回执）。 */
/** 记忆回执；给了 `runs` 只要这几轮的（老 Gateway 不认，照样回整个会话的，并进来结果一样）。 */
export const fetchMemoryChanges = (session: string, runs?: readonly string[]) =>
  get<MemoryChangesResponse>(`/v1/sessions/${enc(session)}/memory-changes`, runs ? { runs: runs.join(",") } : undefined);

export { mergeMemoryChanges };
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
    refetchInterval: (query) => (globalLive() ? false : query.state.data?.bots.some((bot) => bot.running) ? LIVE_POLL_MS : IDLE_POLL_MS),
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

/** 一个 bot（或共享）的文档清单：路径、版本、大小。 */
export function useDocuments(owner: DocOwner) {
  return useQuery({ queryKey: keys.docs(ownerKey(owner)), queryFn: () => fetchDocuments(owner), retry: false });
}

/** 一份文档此刻的样子（还没有时 revision 为 0、正文为空）。 */
export function useDocument(owner: DocOwner, path: string) {
  return useQuery({ queryKey: keys.doc(ownerKey(owner), path), queryFn: () => fetchDocument(owner, path), retry: false });
}

/** 一份文档的修订列表：展开历史时才取。 */
export function useRevisions(owner: DocOwner, path: string, enabled: boolean) {
  return useQuery({ queryKey: keys.docRevisions(ownerKey(owner), path), queryFn: () => fetchRevisions(owner, path), enabled, retry: false });
}

/** 某一版的正文：点开才取，取到不再变。 */
export function useRevision(owner: DocOwner, path: string, revision: number | null) {
  return useQuery({
    queryKey: keys.docRevision(ownerKey(owner), path, revision ?? 0),
    queryFn: () => fetchDocument(owner, path, revision!),
    enabled: revision !== null,
    staleTime: Infinity,
    retry: false,
  });
}

/**
 * 这个会话的记忆回执，只取 `runs`（正文窗口里的那几轮）：首屏一次取窗口里的；后来进窗口的（往上翻出来的、新开的一轮）
 * 只补取缺的那几个；一轮进终态时 `useSessionEvents` 只重取那一轮。旧 Gateway 没有这个接口：当作没有。
 */
export function useMemoryChanges(session: string | undefined, runs: readonly string[]) {
  const queryClient = useQueryClient();
  const latest = useRef(runs);
  latest.current = runs;
  // 这个会话里问过哪几轮（首屏那次 + 补取的）
  const asked = useRef<{ session?: string; runs: Set<string> }>({ runs: new Set() });
  if (asked.current.session !== session) asked.current = { session, runs: new Set() };
  const query = useQuery({
    queryKey: keys.session(session ?? "").memory,
    queryFn: () => {
      const want = [...latest.current];
      want.forEach((run) => asked.current.runs.add(run));
      return fetchMemoryChanges(session!, want);
    },
    enabled: !!session && runs.length > 0,
    retry: false,
  });
  const loaded = !!query.data;
  useEffect(() => {
    if (!session || !loaded) return;
    const missing = runs.filter((run) => !asked.current.runs.has(run));
    if (!missing.length) return;
    missing.forEach((run) => asked.current.runs.add(run));
    void fetchMemoryChanges(session, missing)
      .then((fresh) =>
        queryClient.setQueryData<MemoryChangesResponse>(keys.session(session).memory, (previous) => previous && mergeMemoryChanges(previous, fresh, missing)),
      )
      .catch(() => undefined);
  }, [session, loaded, runs, queryClient]);
  return query;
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

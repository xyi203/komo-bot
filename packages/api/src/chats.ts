import type { ArchiveSessionRequest, BotGreeting, BotTemplateListResponse, ChatListResponse, SessionLifecycleResponse, SessionSummary } from "@komo/protocol";
import { useQuery, type QueryClient } from "@tanstack/react-query";
import { isApiError } from "./errors";
import { globalLive } from "./global-stream";
import { get, post } from "./http";

// 一个 bot 的多条对话（docs/redesign-product.md §4.1、§10 三期）：按 bot 列对话、新建、改名、归档与恢复；
// 新建 bot 的内置模板；空对话的开场白（§4.2）。键都在 `bots` 前缀下：失效 `keys.bots` 时一起重取。

const enc = encodeURIComponent;
const IDLE_POLL_MS = 15_000;
const LIVE_POLL_MS = 4_000;

export const chatKeys = {
  /** 所有按 bot 的对话列表的前缀：新建、改名、归档后失效它。 */
  all: ["bots", "chats"] as const,
  ofBot: (bot: string, archived = false) => ["bots", "chats", bot, { archived }] as const,
  /** 不分 bot 的对话列表（⌘K 按标题搜）。 */
  every: ["bots", "chats", "*"] as const,
  templates: ["bot-templates"] as const,
  greeting: (bot: string) => ["bots", "greeting", bot] as const,
};

/** `GET /v1/chats?bot=`：这个 bot 的主对话打头，再是它名下的支线（在等你的在前，再按最后一句话倒序）。 */
export const fetchBotChats = (bot: string, archived = false) => get<ChatListResponse>("/v1/chats", { bot, archived: archived || undefined });
/** `GET /v1/chats`：所有对话（行上带 `bot`）。 */
export const fetchAllChats = () => get<ChatListResponse>("/v1/chats");
/** 给 bot 新建一段对话（`POST /v1/sessions` 带 `bot`）：标题先空着，第一轮之后按内容自动起。 */
export const createChat = (bot: string) => post<SessionSummary>("/v1/sessions", { bot });
/** 改对话名（`POST /v1/sessions/{id}/name`）。 */
export const renameChat = (session: string, name: string) => post<unknown>(`/v1/sessions/${enc(session)}/name`, { name });
/**
 * 归档一段对话或一个 worker（`POST /v1/sessions/{id}/archive`，逻辑删除，内容都在、能取消归档）。
 * 主对话 400；还在跑的 409——带 `stop` 就先停下再归档（「停下并归档」）。
 */
export const archiveSession = (session: string, stop = false) =>
  post<SessionLifecycleResponse>(`/v1/sessions/${enc(session)}/archive`, { stop: stop || undefined } satisfies ArchiveSessionRequest);
/** 删除（`POST /v1/sessions/{id}/remove`）：在跑的先停下，再逻辑删除；内容不动，但「已归档」里也不再列。主对话 400。 */
export const removeSession = (session: string) => post<SessionLifecycleResponse>(`/v1/sessions/${enc(session)}/remove`, {});
/** 取消归档（`POST /v1/sessions/{id}/restore`）：归档或删除了的回到活着的。 */
export const restoreSession = (session: string) => post<SessionLifecycleResponse>(`/v1/sessions/${enc(session)}/restore`, {});
/** 在跑、不能直接归档（409）：界面改问「停下并归档」。 */
export const isStillRunning = (error: unknown) => isApiError(error) && error.status === 409;
export const fetchBotTemplates = () => get<BotTemplateListResponse>("/v1/bot-templates");
export const fetchBotGreeting = (bot: string) => get<BotGreeting>(`/v1/bots/${enc(bot)}/greeting`);

/** 一个 bot 的对话；有在跑的 4 秒一次，否则 15 秒。老 Gateway 不认 `bot` 时回的是全部对话，调用方按行上的 `bot` 再筛。 */
export function useBotChats(bot: string, archived = false, enabled = true) {
  return useQuery({
    queryKey: chatKeys.ofBot(bot, archived),
    queryFn: () => fetchBotChats(bot, archived),
    enabled,
    retry: false,
    refetchInterval: (query) => (archived || globalLive() ? false : query.state.data?.chats.some((chat) => chat.running) ? LIVE_POLL_MS : IDLE_POLL_MS),
  });
}

/** 所有对话（⌘K 按标题搜、对话页找它归哪个 bot）。 */
export function useAllChats(enabled = true) {
  return useQuery({ queryKey: chatKeys.every, queryFn: fetchAllChats, enabled, retry: false, staleTime: 10_000 });
}

/** 内置模板：取到就不再变。老 Gateway 没有这个接口：当作没有模板。 */
export function useBotTemplates(enabled = true) {
  return useQuery({ queryKey: chatKeys.templates, queryFn: fetchBotTemplates, enabled, retry: false, staleTime: Infinity });
}

/** 空对话的开场白：Gateway 按 SOUL.md 缓存，这边 5 分钟内不重取。拿不到（出错、老 Gateway）由调用方退回通用一句。 */
export function useBotGreeting(bot: string | undefined) {
  return useQuery({ queryKey: chatKeys.greeting(bot ?? ""), queryFn: () => fetchBotGreeting(bot!), enabled: !!bot, retry: false, staleTime: 5 * 60_000 });
}

/** 新建、改名、归档、恢复之后：按 bot 的与全部的对话列表都重取。 */
export function invalidateChats(queryClient: QueryClient) {
  return Promise.all([queryClient.invalidateQueries({ queryKey: chatKeys.all }), queryClient.invalidateQueries({ queryKey: ["sessions"] })]);
}

/** 归档、删除、取消归档之后：对话列表、bot 的 worker（活动面板、已归档）、bot 行与会话都重取。 */
export function invalidateSessionLists(queryClient: QueryClient) {
  return Promise.all([queryClient.invalidateQueries({ queryKey: ["bots"] }), queryClient.invalidateQueries({ queryKey: ["sessions"] })]);
}

import type { MemoryRecallResponse, ProviderMemoryList } from "@komo/protocol";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { get, post } from "./http";
import { keys } from "./keys";

export type { MemoryScope } from "@komo/protocol";

// 记忆交给 Hindsight（docs/lean.md §5）：网页只读它存着的条目、按一句话搜。删除与编辑去 Hindsight 自己的控制台。

/** Hindsight 存着的条目，一页；没配记忆服务时 `provider` 为空。只读。 */
export const fetchProviderMemories = (query: string, offset: number, limit: number, signal?: AbortSignal) =>
  get<ProviderMemoryList>("/v1/memory-provider", { ...(query ? { query } : {}), offset, limit }, signal);

/** 按一句话召回：与 `komo memory recall` 同一个接口，操作者身份，查全部作用域。 */
export const recallMemories = (query: string, limit: number, signal?: AbortSignal) =>
  post<MemoryRecallResponse>("/v1/memory/recall", { query, limit }, signal);

const PROVIDER_PAGE = 50;
const RECALL_LIMIT = 20;

/** 记忆页的清单：一页 50 条，点"显示更多"取下一页；关键词变了从头取。 */
export function useProviderMemories(query: string) {
  return useInfiniteQuery({
    queryKey: keys.memoryProvider(query),
    queryFn: ({ pageParam, signal }) => fetchProviderMemories(query, pageParam, PROVIDER_PAGE, signal),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((sum, page) => sum + page.items.length, 0);
      return !last.error && last.items.length > 0 && loaded < last.total ? loaded : undefined;
    },
    retry: false,
    staleTime: 30_000,
  });
}

/** 记忆页的搜索：关键词非空才查，结果按关键词缓存。连不上时 Gateway 回 `memory_unavailable`，由调用方显示。 */
export function useMemoryRecall(query: string) {
  return useQuery({
    queryKey: keys.memoryRecall(query),
    queryFn: ({ signal }) => recallMemories(query, RECALL_LIMIT, signal),
    enabled: query !== "",
    retry: false,
    staleTime: 15_000,
  });
}

/** Hindsight 的连接状态（设置页）：只取第一页的一条，看有没有配、连不连得上、总共多少条。 */
export function useMemoryStatus() {
  return useQuery({
    queryKey: keys.memoryStatus,
    queryFn: ({ signal }) => fetchProviderMemories("", 0, 1, signal),
    retry: false,
    staleTime: 30_000,
  });
}

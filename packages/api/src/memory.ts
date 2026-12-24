import type { ProviderMemoryList } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { get } from "./http";
import { keys } from "./keys";

export type { MemoryScope } from "@komo/protocol";

// 记忆交给 Hindsight（docs/lean.md §5）：网页按 bot 搜它（bot 设置里，见 `useBotRecall`）；删除与编辑去 Hindsight 自己的控制台。

/** Hindsight 存着的条目，一页；没配记忆服务时 `provider` 为空。只读。 */
export const fetchProviderMemories = (query: string, offset: number, limit: number, signal?: AbortSignal) =>
  get<ProviderMemoryList>("/v1/memory-provider", { ...(query ? { query } : {}), offset, limit }, signal);

/** 记忆没在积累：没配记忆服务，或配了连不上。状态没取到时当没事，不误报。 */
export const memoryProblem = (status: ProviderMemoryList | undefined): "none" | "down" | null =>
  !status ? null : !status.provider ? "none" : status.error ? "down" : null;

/** Hindsight 的连接状态（设置页与设置入口上的点）：只取第一页的一条，看有没有配、连不连得上、总共多少条。 */
export function useMemoryStatus() {
  return useQuery({
    queryKey: keys.memoryStatus,
    queryFn: ({ signal }) => fetchProviderMemories("", 0, 1, signal),
    retry: false,
    staleTime: 30_000,
    refetchInterval: 300_000,
  });
}

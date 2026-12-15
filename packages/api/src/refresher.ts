import type { QueryClient } from "@tanstack/react-query";
import { mergeScope, type SideKey } from "./side-scope";

/** 事件影响到侧栏和右栏的，按需重取那一块（合并成 400 ms 内一次；合并期间来过几档就取几档的并集）。 */
function sideRefresher(queryClient: QueryClient) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let scope: readonly SideKey[] = [];
  const schedule = (next: readonly SideKey[]) => {
    scope = mergeScope(scope, next);
    clearTimeout(timer);
    timer = setTimeout(() => {
      const now = scope;
      scope = [];
      for (const { queryKey, exact, predicate } of now) {
        void queryClient.invalidateQueries({ queryKey, exact, predicate: predicate && ((query) => predicate(query.queryKey)) });
      }
    }, 400);
  };
  return { schedule };
}

const shared = new WeakMap<QueryClient, ReturnType<typeof sideRefresher>>();

/**
 * 一个 Query 客户端一份：当前会话的事件流与全局事件流共用，同一件事两边各来一次（比如当前会话的 Run 结束）
 * 也落在同一个 400 ms 窗口里，只重取一遍。
 */
export function sharedRefresher(queryClient: QueryClient) {
  let refresher = shared.get(queryClient);
  if (!refresher) shared.set(queryClient, (refresher = sideRefresher(queryClient)));
  return refresher;
}

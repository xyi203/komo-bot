import { useCallback, useState } from "react";
import { browserStore, readRemembered, writeRemembered, type RememberStore } from "../../lib/remembered.ts";

// 对话里交回后的 worker 卡片「展开结果 / 收起」：用户点过的记在这个浏览器的 localStorage（键 komo.worker-cards，
// 条目是「会话 id|worker 短号」，值是收起没有），刷新后照旧；没点过的保持默认（展开）。上限与 LRU 见 lib/remembered。

export const WORKER_CARDS_KEY = "komo.worker-cards";

export function workerCardId(session: string, handle: string): string {
  return session + "|" + handle;
}

export function readWorkerCollapsed(session: string, handle: string, store: RememberStore | undefined = browserStore()): boolean | undefined {
  return readRemembered(WORKER_CARDS_KEY, workerCardId(session, handle), store);
}

export function writeWorkerCollapsed(session: string, handle: string, collapsed: boolean, store: RememberStore | undefined = browserStore()): void {
  writeRemembered(WORKER_CARDS_KEY, workerCardId(session, handle), collapsed, store);
}

/** 卡片收起没有：初值读记着的，没记过（或不知道会话）用 defaultCollapsed；点了写回。 */
export function useWorkerCollapsed(session: string | undefined, handle: string, defaultCollapsed = false): [boolean, (collapsed: boolean) => void] {
  const [collapsed, setCollapsed] = useState(() => (session ? readWorkerCollapsed(session, handle) : undefined) ?? defaultCollapsed);
  const set = useCallback(
    (next: boolean) => {
      setCollapsed(next);
      if (session) writeWorkerCollapsed(session, handle, next);
    },
    [session, handle],
  );
  return [collapsed, set];
}

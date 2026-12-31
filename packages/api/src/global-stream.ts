import type { GlobalFrame } from "@komo/protocol";
import type { QueryClient } from "@tanstack/react-query";
import { useSyncExternalStore } from "react";
import type { AuthMeResponse } from "@komo/protocol";
import { fetchAuthMe } from "./auth";
import { keys } from "./keys";
import { sharedRefresher } from "./refresher";
import { globalScope, SIDE_ALL } from "./side-scope";
import { notifyUnauthorized } from "./unauthorized";
import { onWake } from "./wake";

// 全局事件流（`GET /v1/events/stream`，docs/web.md）：跨会话的「什么变了」摘要帧。连着的时候各清单不再定时轮询，
// 按帧失效重取；断开期间（以及老 Gateway 没有这条流时）退回原来的轮询。

/** `event:` 行的名字，就是 `GlobalChange` 的 `kind`。 */
const KINDS = ["run", "talk", "workers", "jobs", "automations", "items", "resync"] as const;
const RETRY_MIN_MS = 500;
const RETRY_MAX_MS = 4000;

let live = false;
const listeners = new Set<() => void>();

function setLive(next: boolean) {
  if (live === next) return;
  live = next;
  for (const listener of listeners) listener();
}

/** 全局流现在连着没有：连着就不必定时轮询（各 `refetchInterval` 里问它）。 */
export function globalLive(): boolean {
  return live;
}

export function useGlobalLive(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    globalLive,
    () => false,
  );
}

/** Gateway 有没有这条流：老 Gateway 回 404（别的状态、连不上都当有，照常退避重连）。 */
async function supported(): Promise<boolean> {
  try {
    const response = await fetch("/v1/events/stream", { credentials: "same-origin", headers: { accept: "application/json" } });
    return response.status !== 404;
  } catch {
    return true;
  }
}

let running: (() => void) | undefined;

/**
 * 跟着登录态挂全局流（应用启动时调一次）：`/auth/me` 缓存说登着就连，说没登（401、退出）就断。
 * 返回取消跟随的函数。
 */
export function followGlobalStream(queryClient: QueryClient): () => void {
  const sync = () => {
    const me = queryClient.getQueryData<AuthMeResponse>(keys.authMe);
    if (me?.authenticated) startGlobalStream(queryClient);
    else running?.();
  };
  sync();
  const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
    if (event.query.queryKey[0] === keys.authMe[0] && event.query.queryKey[1] === keys.authMe[1]) sync();
  });
  return () => {
    unsubscribe();
    running?.();
  };
}

/**
 * 挂上全局流（应用里只一条，登录后才调；重复调回同一个取消函数）。断开后按会话流同样的退避自己重连，带上游标
 * 让 Gateway 补发；游标续不上时 Gateway 先给一帧 `resync`。每次断开、重新连上都把各清单失效一遍：断开时让
 * 轮询重新计时接手，连上时补齐断开期间的变化。
 */
export function startGlobalStream(queryClient: QueryClient): () => void {
  if (running) return running;
  const refresh = sharedRefresher(queryClient);
  let cursor = 0;
  let source: EventSource | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let delay = RETRY_MIN_MS;
  let stopped = false;
  let everOpened = false;

  const retry = (es: EventSource, wait: number) => {
    if (!stopped && source === es) timer = setTimeout(open, wait);
  };

  const open = () => {
    const es = new EventSource(`/v1/events/stream?from=${cursor}`, { withCredentials: true });
    source = es;
    es.onopen = () => {
      const reopened = everOpened;
      everOpened = true;
      delay = RETRY_MIN_MS;
      setLive(true);
      if (reopened) refresh.schedule(SIDE_ALL);
    };
    for (const name of KINDS) {
      es.addEventListener(name, (message) => {
        let frame: GlobalFrame;
        try {
          frame = JSON.parse((message as MessageEvent<string>).data) as GlobalFrame;
        } catch {
          return;
        }
        cursor = Math.max(cursor, frame.id);
        const scope = globalScope(frame);
        if (scope) refresh.schedule(scope);
      });
    }
    es.onerror = () => {
      es.close();
      if (stopped) return;
      if (live) {
        setLive(false);
        refresh.schedule(SIDE_ALL);
      }
      const wait = delay;
      delay = Math.min(delay * 2, RETRY_MAX_MS);
      // 同会话流：先问还登着没有（EventSource 看不到 401）；从没连上过的再探一下是不是老 Gateway
      void fetchAuthMe().then(
        async (me) => {
          if (stopped || source !== es) return;
          if (!me.authenticated) {
            notifyUnauthorized();
            return;
          }
          if (!everOpened && !(await supported())) return; // 老 Gateway：一直轮询
          retry(es, wait);
        },
        () => retry(es, wait),
      );
    };
  };

  open();
  const sleep = onWake((doubtful) => {
    if (!doubtful && source?.readyState !== EventSource.CLOSED) return;
    clearTimeout(timer);
    source?.close();
    delay = RETRY_MIN_MS;
    open();
  });
  running = () => {
    stopped = true;
    sleep();
    running = undefined;
    if (timer) clearTimeout(timer);
    source?.close();
    setLive(false);
  };
  return running;
}

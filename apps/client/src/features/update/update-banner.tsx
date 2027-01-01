import { useEffect, useRef, useSyncExternalStore } from "react";
import { m } from "@/paraglide/messages.js";
import { prepareLatest, reloadToLatest } from "@/lib/pwa";
import { useStreamStatus } from "@/lib/stream-status";
import { CHECK_INTERVAL_MS, type CheckReason, DEV_BUILD, isChunkLoadError, isReconnect, isStale, parseBuildId, shouldCheck } from "@/lib/build-version";

/** 构建时编进来的构建号（vite.config.ts 的 define）；开发模式是 "dev"。 */
const CURRENT = typeof __KOMO_BUILD__ === "string" ? __KOMO_BUILD__ : DEV_BUILD;

// 过期与否是全局的一件事：chunk 加载失败在任何地方报出来都直接置上
let stale = false;
const listeners = new Set<() => void>();
function markStale() {
  if (stale) return;
  stale = true;
  for (const listener of listeners) listener();
}
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

/** 开发模式没有构建号，不检查。 */
const enabled = () => typeof window !== "undefined" && CURRENT !== DEV_BUILD;

let lastCheckAt: number | null = null;
async function check(reason: CheckReason) {
  if (!shouldCheck(reason, Date.now(), lastCheckAt, stale)) return;
  lastCheckAt = Date.now();
  try {
    const res = await fetch("/", { cache: "no-store", credentials: "same-origin", headers: { accept: "text/html" } });
    if (!res.ok) return;
    if (!isStale(CURRENT, parseBuildId(await res.text()))) return;
    // 先下好再提示，点了马上就换
    await prepareLatest();
    markStale();
  } catch {
    // 断网、Gateway 在重启：下次再说
  }
}

/**
 * 盯着服务器上的网页版本：启动时、页面回到前台、事件流重连、每 10 分钟各查一次；懒加载的 chunk 取不到（旧页面要的
 * chunk 已被新部署删掉）直接算过期。返回此刻是否过期。
 */
function useStaleVersion(): boolean {
  const value = useSyncExternalStore(subscribe, () => stale, () => false);
  const stream = useStreamStatus();
  const previous = useRef<string | null>(null);

  useEffect(() => {
    if (!enabled()) return;
    void check("start");
    const onVisible = () => document.visibilityState === "visible" && void check("visible");
    const onChunkError = (error: unknown) => isChunkLoadError(error) && markStale();
    const onPreloadError = (event: Event) => onChunkError((event as Event & { payload?: unknown }).payload);
    const onRejection = (event: PromiseRejectionEvent) => onChunkError(event.reason);
    const onError = (event: ErrorEvent) => onChunkError(event.error ?? event.message);
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener("vite:preloadError", onPreloadError);
    window.addEventListener("unhandledrejection", onRejection);
    window.addEventListener("error", onError);
    const timer = setInterval(() => void check("interval"), CHECK_INTERVAL_MS);
    return () => {
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener("vite:preloadError", onPreloadError);
      window.removeEventListener("unhandledrejection", onRejection);
      window.removeEventListener("error", onError);
      clearInterval(timer);
    };
  }, []);

  useEffect(() => {
    if (enabled() && isReconnect(previous.current, stream)) void check("reconnect");
    previous.current = stream;
  }, [stream]);

  return value;
}

/**
 * 网页有新版本：顶栏下方居中一枚小胶囊「komo 有新版本 · 刷新」，不挡操作（只有胶囊本身接点击）。
 * 点了整页重载。输入框没发出去的字每次改动都已经写进 localStorage 草稿（`composer/draft.ts`），重载后原样回来。
 */
export function UpdateBanner() {
  const stale = useStaleVersion();
  if (!stale) return null;
  return (
    <div className="pointer-events-none fixed inset-x-0 top-[calc(env(safe-area-inset-top)+64px)] z-40 flex justify-center px-4">
      <button
        type="button"
        role="status"
        onClick={() => void reloadToLatest()}
        className="process-in pointer-events-auto flex max-w-full cursor-pointer items-center gap-1.5 rounded-full bg-card px-3.5 py-1.5 text-label text-text shadow-[0_0_0_1px_var(--color-ring),0_4px_16px_rgb(0_0_0/0.12)] hover:bg-hover-on-white"
      >
        <span className="truncate">{m.update_available()}</span>
        <span className="text-faint">·</span>
        <span className="shrink-0 font-medium text-accent">{m.update_reload()}</span>
      </button>
    </div>
  );
}

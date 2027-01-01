import { useRouter } from "@tanstack/react-router";
import { useEffect } from "react";

/**
 * 能不能用 service worker：浏览器支持、安全上下文（https 或 localhost）。
 */
export function serviceWorkerUsable(): boolean {
  return (
    typeof window !== "undefined" &&
    "serviceWorker" in navigator &&
    window.isSecureContext &&
    (location.protocol === "https:" || location.protocol === "http:")
  );
}

/**
 * 应用启动时注册 `/sw.js`（收推送、把网页留在设备上，见 public/sw.js），并接 service worker 发来的
 * 「跳到某个站内路径」：点通知时已开着的窗口由它聚焦后让这里用路由跳，不整页刷新。
 * 注册失败只记一条控制台日志：没有 service worker 只是收不到推送、每次打开都要重新下，网页照常用。
 */
export function useServiceWorker() {
  const router = useRouter();
  useEffect(() => {
    if (!serviceWorkerUsable()) return;
    const onMessage = (event: MessageEvent) => {
      const data = event.data as { type?: string; url?: unknown } | null;
      if (data?.type === "komo:navigate" && typeof data.url === "string" && data.url.startsWith("/")) router.history.push(data.url);
    };
    navigator.serviceWorker.addEventListener("message", onMessage);
    navigator.serviceWorker
      .register("/sw.js", { scope: "/" })
      .then(prepareLatest)
      .catch((error: unknown) => console.warn("service worker 注册失败", error));
    return () => navigator.serviceWorker.removeEventListener("message", onMessage);
  }, [router]);
}

/** 下齐一代网页最多等这么久。 */
const PREPARE_MS = 20_000;

/** 让 service worker 把最新一代网页下齐，之后重载就是它。没有 service worker、没下成是 false。 */
export async function prepareLatest(): Promise<boolean> {
  if (!serviceWorkerUsable()) return false;
  const worker = (await navigator.serviceWorker.getRegistration("/")) && (await navigator.serviceWorker.ready).active;
  if (!worker) return false;
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = (event) => resolve(event.data === true);
    setTimeout(() => resolve(false), PREPARE_MS);
    worker.postMessage({ type: "komo:update" }, [port2]);
  });
}

/** 换到最新一代：没下齐就扔掉留着的，重载时直接找 Gateway 要。 */
export async function reloadToLatest(): Promise<void> {
  if (!(await prepareLatest()) && "caches" in window) {
    for (const name of await caches.keys()) await caches.delete(name);
  }
  location.reload();
}

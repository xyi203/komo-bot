import { boot } from "@komo/api";
import { useEffect, useState, useSyncExternalStore } from "react";

/** 每秒（或 `intervalMs`）换一次的"现在"：只在 `active`（有东西在跑）时走表。 */
export function useNow(active: boolean, intervalMs = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), intervalMs);
    return () => clearInterval(id);
  }, [active, intervalMs]);
  return now;
}

/** 窄屏（单栏布局）的断点；`styles.css` 里的 `narrow:` 变体用同一个值。 */
export const NARROW_QUERY = "(max-width: 900px)";

/** 现在是不是窄屏布局。 */
export const useNarrow = () => useMediaQuery(NARROW_QUERY);

/** 手机宽度：设置从底部升起，先是一张列表再点进各类。和各处的 `max-[600px]:` 同一个值。 */
export const usePhone = () => useMediaQuery("(max-width: 600px)");

/** 媒体查询是否命中（窄屏布局用）。服务端画首屏时按请求头猜是不是手机，预渲染壳时当作宽屏。 */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (notify) => {
      const list = window.matchMedia(query);
      list.addEventListener("change", notify);
      return () => list.removeEventListener("change", notify);
    },
    () => window.matchMedia(query).matches,
    () => !!boot()?.phone && query.startsWith("(max-width"),
  );
}

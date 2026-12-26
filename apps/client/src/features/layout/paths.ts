/** 窄屏上的首页：`/bots`，铺满一屏的侧栏（宽屏上这个地址会跳到默认 bot）。 */
export const isBotListPath = (pathname: string) => pathname.replace(/\/$/, "") === "/bots";

/** 当前路径对应哪个 bot；不在 bot 页是 `null`。 */
export function botKeyOf(pathname: string): string | null {
  if (!pathname.startsWith("/bots/")) return null;
  const rest = pathname.slice("/bots/".length).split("/")[0];
  return rest ? decodeURIComponent(rest) : null;
}

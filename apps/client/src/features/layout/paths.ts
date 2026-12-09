/** bot 页的地址：`/bots`（窄屏上是 bot 列表那一屏）、`/bots/$id`（这个 bot 的主会话）、`/bots/$id/settings`（它的设置）。 */
export const isBotPath = (pathname: string) => pathname === "/bots" || pathname.startsWith("/bots/");

/** 窄屏上的 bot 列表那一屏：`/bots`（宽屏上这个地址会跳到默认 bot）。 */
export const isBotListPath = (pathname: string) => pathname.replace(/\/$/, "") === "/bots";

/** 定时（Automations）页的地址：`/automations`。 */
export const isAutomationsPath = (pathname: string) => pathname === "/automations" || pathname.startsWith("/automations/");

/** 目标页的地址：`/goals`、目标详情与旧的 `/matters` 地址。 */
export const isGoalsPath = (pathname: string) => pathname.startsWith("/goals") || pathname.startsWith("/matters");

/** 归在 Bots 下面的页（窄屏标签栏上高亮 Bots）：bot 页，和从活动面板、搜索点进来的 worker 等会话页（`/sessions/$id`）。 */
export const hasBotColumn = (pathname: string) => isBotPath(pathname) || pathname.startsWith("/sessions/");

/** 窄屏上不画底部标签栏的页：bot 的会话与设置（输入框贴底）、会话页、目标的详情页（带返回）。 */
export function hidesTabBar(pathname: string): boolean {
  if (isBotPath(pathname)) return !isBotListPath(pathname);
  return pathname.startsWith("/sessions/") || /^\/goals\/[^/]+/.test(pathname);
}

/** 当前路径对应哪个 bot；不在 bot 页是 `null`。 */
export function botKeyOf(pathname: string): string | null {
  if (!pathname.startsWith("/bots/")) return null;
  const rest = pathname.slice("/bots/".length).split("/")[0];
  return rest ? decodeURIComponent(rest) : null;
}

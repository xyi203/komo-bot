/** 当前路径对应哪个 bot；不在 bot 页是 `null`。 */
export function botKeyOf(pathname: string): string | null {
  if (!pathname.startsWith("/bots/")) return null;
  const rest = pathname.slice("/bots/".length).split("/")[0];
  return rest ? decodeURIComponent(rest) : null;
}

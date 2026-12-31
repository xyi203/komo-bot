/** 后台待过这么久，连接多半已经被系统收走，浏览器却不一定报错。 */
const AWAY_MS = 30_000;

/**
 * 网络恢复、页面回到前台时叫一声，返回取消函数。`doubtful` 是原来的连接还看着连着也不能信，要重开：
 * 换过网络，或在后台待久了。
 */
export function onWake(wake: (doubtful: boolean) => void): () => void {
  let hiddenAt: number | undefined;
  const onVisibility = () => {
    if (document.visibilityState === "hidden") {
      hiddenAt = Date.now();
      return;
    }
    wake(hiddenAt !== undefined && Date.now() - hiddenAt >= AWAY_MS);
    hiddenAt = undefined;
  };
  const onOnline = () => wake(true);
  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("online", onOnline);
  return () => {
    document.removeEventListener("visibilitychange", onVisibility);
    window.removeEventListener("online", onOnline);
  };
}

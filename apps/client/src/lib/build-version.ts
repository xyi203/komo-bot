/**
 * 网页版本过期检查的纯逻辑（`features/update/` 用；node 测试见 build-version.test.ts）。
 *
 * 构建时 vite 把一个构建号编进包里（`__KOMO_BUILD__`），同一个号也写进预渲染壳的
 * `<meta name="komo-build">`。运行时取一次 `/`（Gateway 托管的壳，几 KB），解析出服务器上现在那一代的构建号，
 * 和包里的比：不一样就说明这个标签页 / 主屏 PWA 还开着旧 JS，提示刷新。不加后端字段。
 */

/** 开发模式（vite dev）没有构建号：不检查。 */
export const DEV_BUILD = "dev";

/** 回到前台、事件流重连这类事件触发的检查，两次之间至少隔这么久（免得来回切标签页时一直取）。 */
export const CHECK_MIN_GAP_MS = 30_000;
/** 定时检查的间隔。 */
export const CHECK_INTERVAL_MS = 10 * 60_000;

const META = /<meta\b[^>]*\bname=["']komo-build["'][^>]*>/i;
const CONTENT = /\bcontent=["']([^"']*)["']/i;

/** 从壳的 HTML 里取构建号；没有这个 meta（旧构建、不是壳）时返回 null。 */
export function parseBuildId(html: string): string | null {
  const tag = META.exec(html)?.[0];
  const id = tag && CONTENT.exec(tag)?.[1]?.trim();
  return id || null;
}

/** 服务器上的构建号和包里的不一样：两边都得是真的构建号才算（取不到、开发模式都不算过期）。 */
export function isStale(current: string, server: string | null): boolean {
  return !!current && current !== DEV_BUILD && !!server && server !== current;
}

export type CheckReason = "visible" | "reconnect" | "interval" | "start";

/** 这次要不要真去取：已经知道过期了就不再取；定时与启动照取；回到前台 / 重连离上次不到 CHECK_MIN_GAP_MS 不取。 */
export function shouldCheck(reason: CheckReason, now: number, lastCheckAt: number | null, stale: boolean): boolean {
  if (stale) return false;
  if (reason === "interval" || reason === "start" || lastCheckAt === null) return true;
  return now - lastCheckAt >= CHECK_MIN_GAP_MS;
}

/** 事件流从「重连中」回到「已连上」：可能是 Gateway 重启换了新版本。 */
export function isReconnect(previous: string | null | undefined, next: string): boolean {
  return previous === "reconnecting" && next === "open";
}

/**
 * 写在壳里的一小段：手机 App 会拿存着的旧壳打开，它要的入口脚本或样式可能已被新部署删掉，那样什么都画不出来，
 * 上面的检查也跑不到。取不到就整页重载一次去拿新壳；留在设备上的那份也先扔掉
 * （`public/sw.js`），不然重载拿到的还是它。一分钟内不重复，免得断网时来回刷。
 */
export const STALE_SHELL_BOOT = `addEventListener("error",function(e){var t=e.target;if(!t||t.tagName!=="SCRIPT"&&t.rel!=="stylesheet")return;try{var k="komo.reloadedAt",n=Date.now();if(n-(+sessionStorage.getItem(k)||0)<60000)return;sessionStorage.setItem(k,n)}catch(x){return}var go=function(){location.reload()};self.caches?caches.keys().then(function(k){return Promise.all(k.map(function(n){return caches.delete(n)}))}).then(go,go):go()},true);`;

const CHUNK_ERROR = /Failed to fetch dynamically imported module|error loading dynamically imported module|Importing a module script failed|Unable to preload CSS|ChunkLoadError|Loading (?:CSS )?chunk [\w-]+ failed/i;

/** 懒加载的 chunk 取不到（旧页面要的 chunk 在新部署里已删掉，404）：各浏览器 / vite 的报错文字各不一样，按文字认。 */
export function isChunkLoadError(error: unknown): boolean {
  if (!error) return false;
  const name = typeof error === "object" && "name" in error ? String((error as { name: unknown }).name) : "";
  const message = typeof error === "object" && "message" in error ? String((error as { message: unknown }).message) : String(error);
  return name === "ChunkLoadError" || CHUNK_ERROR.test(message);
}

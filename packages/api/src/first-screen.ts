import type { EventPage, FirstScreenResponse } from "@komo/protocol";

// 首屏要的三样（登录状态、bot 列表、要打开的那段对话的末尾）一次取回：`GET /v1/first-screen`。
// 请求由壳里的一小段脚本发出，和网页的脚本一起下，不等它们下完、跑起来。

declare global {
  interface Window {
    __komoFirst?: Promise<Response | null>;
  }
}

/** 写在壳的 `<head>` 里。地址里点名了 bot 或会话就带上，和网页要打开的是同一段。 */
export const FIRST_SCREEN_BOOT = `try{var p=location.pathname.split("/"),q=p[2]&&{bots:"bot",sessions:"session"}[p[1]];window.__komoFirst=fetch("/v1/first-screen"+(q?"?"+q+"="+p[2]:""),{credentials:"same-origin",headers:{accept:"application/json"}}).catch(function(){return null})}catch(e){}`;

/** Gateway 正在重启（连不上、代理回 5xx）时隔这么久再试，都不行就交给各接口自己报错。 */
const RETRY_MS = [300, 700, 1000, 2000, 3000];

const down = (response: Response | null) => !response || response.status >= 500;

async function load(): Promise<FirstScreenResponse | undefined> {
  const started = window.__komoFirst;
  if (!started) return undefined;
  let response = await started;
  for (const wait of RETRY_MS) {
    if (!down(response) || !navigator.onLine) break;
    await new Promise((resolve) => setTimeout(resolve, wait));
    response = await fetch("/v1/first-screen", { credentials: "same-origin", headers: { accept: "application/json" } }).catch(() => null);
  }
  // 旧 Gateway 没有这个接口（404）：当作没取到
  return response?.ok ? ((await response.json()) as FirstScreenResponse) : undefined;
}

let loading: Promise<FirstScreenResponse | undefined> | undefined;

export const firstScreen = () => (loading ??= load().catch(() => undefined));

let eventsTaken = false;

/** 首屏带回来的那段对话的末尾，只给第一段打开的对话用一次；不是这一段就没有。 */
export async function takeFirstEvents(session: string): Promise<EventPage | undefined> {
  if (eventsTaken) return undefined;
  eventsTaken = true;
  const events = (await firstScreen())?.events;
  return events?.session === session ? events : undefined;
}

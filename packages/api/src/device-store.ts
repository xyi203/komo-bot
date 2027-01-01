import type { AuthMeResponse, BotListResponse } from "@komo/protocol";
import type { QueryClient } from "@tanstack/react-query";
import { type SessionEventsData, slimEvent, trimWindow } from "./event-window";
import { keys } from "./keys";

// 上次看到的内容存在这台设备上（IndexedDB）：登录状态、bot 列表、最近几段对话的末尾。打开时先画这份，再向 Gateway 取新的。
// 只是显示用的副本：读写失败就当没存过。登录失效或退出时整份清掉。

const STORE = "kept";
/** 每段对话存最后约多少条事件，最多存几段。 */
const EVENTS = 150;
const SESSIONS = 12;

interface Kept {
  key: string;
  /** 存的时候数据是什么形状：形状变了就不用，免得旧数据画崩新页面。 */
  shape: string;
  at: number;
  value: unknown;
}

let shape = "";
/** 登录着才存。退出后还没卸下的页面可能再来存一次，靠它挡住。 */
let signedIn = false;
let opening: Promise<IDBDatabase> | undefined;

function database(): Promise<IDBDatabase> {
  opening ??= new Promise((resolve, reject) => {
    const request = indexedDB.open("komo", 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE, { keyPath: "key" });
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return opening;
}

async function run<T>(mode: IDBTransactionMode, body: (store: IDBObjectStore) => IDBRequest<T>): Promise<T | undefined> {
  if (typeof indexedDB === "undefined") return undefined;
  try {
    const store = (await database()).transaction(STORE, mode).objectStore(STORE);
    const request = body(store);
    return await new Promise((resolve, reject) => {
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
  } catch {
    return undefined;
  }
}

async function read<T>(key: string): Promise<T | undefined> {
  const kept = await run<Kept | undefined>("readonly", (store) => store.get(key));
  return kept?.shape === shape ? (kept.value as T) : undefined;
}

async function write(key: string, value: unknown): Promise<void> {
  if (!signedIn) return;
  await run("readwrite", (store) => store.put({ key, shape, at: Date.now(), value } satisfies Kept));
}

const sessionKey = (session: string) => `session:${session}`;

export const readKeptEvents = (session: string) => read<SessionEventsData>(sessionKey(session));

export async function keepEvents(session: string, data: SessionEventsData): Promise<void> {
  const tail = trimWindow(data, EVENTS);
  await write(sessionKey(session), { ...tail, events: tail.events.map(slimEvent) });
  const all = (await run<Kept[]>("readonly", (store) => store.getAll(IDBKeyRange.bound("session:", "session:\uffff")))) ?? [];
  for (const old of all.sort((a, b) => b.at - a.at).slice(SESSIONS)) await run("readwrite", (store) => store.delete(old.key));
}

/**
 * 应用启动时调一次：先用存着的登录状态与 bot 列表把界面画出来（已经取到新的就不盖），之后跟着缓存把新的存下。
 * 存着的说登着、其实已经失效的，`/auth/me` 一回来就换成登录页。
 */
export function keepOnDevice(queryClient: QueryClient, currentShape: string): void {
  shape = currentShape;
  const kept = [
    [keys.authMe, "auth"],
    [keys.bots, "bots"],
  ] as const;
  queryClient.getQueryCache().subscribe((event) => {
    if (event.type !== "updated" || event.action.type !== "success") return;
    const entry = kept.find(([key]) => event.query.queryHash === JSON.stringify(key));
    if (!entry) return;
    const data = event.query.state.data as AuthMeResponse | BotListResponse;
    if (entry[0] === keys.authMe) {
      signedIn = (data as AuthMeResponse).authenticated;
      if (!signedIn) return void run("readwrite", (store) => store.clear());
      // bot 列表可能比登录状态先回来，那时还不敢存
      const bots = queryClient.getQueryData(keys.bots);
      if (bots !== undefined) void write("bots", bots);
    }
    // 刚从这里读出来放进去的，不用再写回去
    if (!event.action.manual) void write(entry[1], data);
  });
  for (const [key, name] of kept) {
    void read(name).then((value) => {
      if (value !== undefined && queryClient.getQueryData(key) === undefined) queryClient.setQueryData(key, value);
    });
  }
}

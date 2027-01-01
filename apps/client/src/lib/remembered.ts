// 界面上「记住用户点过的开关」的小工具（侧栏展开 / 收起、对话里 worker 卡片的展开结果 / 收起）：
// 一个 localStorage 键存一份 { 条目 id: 布尔 }，键的先后就是最近点过的先后（旧的在前），超过上限丢最久没点过的（LRU），
// 不会越攒越多。每次写都重读一遍再写，别的标签页刚记的不丢。读写失败（隐私模式、配额）就当没记过，界面照常，只是不记住。

import { hideStored } from "./hydration";

export type RememberStore = Pick<Storage, "getItem" | "setItem">;

export const REMEMBER_LIMIT = 200;

export function browserStore(): RememberStore | undefined {
  try {
    return typeof window === "undefined" ? undefined : window.localStorage;
  } catch {
    return undefined;
  }
}

export function parseRemembered(text: string | null): Record<string, boolean> {
  if (!text) return {};
  try {
    const raw: unknown = JSON.parse(text);
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
    const out: Record<string, boolean> = {};
    for (const [key, value] of Object.entries(raw)) if (typeof value === "boolean") out[key] = value;
    return out;
  } catch {
    return {};
  }
}

/** 某一条记着的值；没记过（或读不了）是 undefined，调用方用自己的默认。 */
export function readRemembered(storeKey: string, id: string, store: RememberStore | undefined = browserStore()): boolean | undefined {
  if (!store) return undefined;
  try {
    const value = parseRemembered(store.getItem(storeKey))[id];
    return value === undefined || hideStored() ? undefined : value;
  } catch {
    return undefined;
  }
}

/** 记一条：挪到最后，超出上限丢最前面的。 */
export function writeRemembered(storeKey: string, id: string, value: boolean, store: RememberStore | undefined = browserStore(), limit = REMEMBER_LIMIT): void {
  if (!store) return;
  try {
    const entries = Object.entries(parseRemembered(store.getItem(storeKey))).filter(([key]) => key !== id);
    entries.push([id, value]);
    store.setItem(storeKey, JSON.stringify(Object.fromEntries(entries.slice(Math.max(0, entries.length - limit)))));
  } catch {
    // 不记住而已
  }
}

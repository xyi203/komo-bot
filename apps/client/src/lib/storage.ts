// 偏好只存在这个浏览器的 localStorage（与原型同一组键，`komo.*`）。读写都可能抛（隐私模式、配额），
// 失败就当没存过：界面照常工作，只是不记住。

import { hideStored } from "./hydration";

export function readStored<T>(key: string, parse: (raw: unknown) => T | undefined, fallback: T): T {
  if (typeof window === "undefined") return fallback;
  try {
    const text = window.localStorage.getItem(key);
    if (text === null || hideStored()) return fallback;
    let raw: unknown = text;
    try {
      raw = JSON.parse(text);
    } catch {
      // 不是 JSON：原型里 group / sort / filter 存的是裸字符串
    }
    return parse(raw) ?? fallback;
  } catch {
    return fallback;
  }
}

export function writeStored(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // 不记住而已
  }
}

/** 取值受限的字符串偏好（`group` / `sort` / `filter`）。 */
export function oneOf<T extends string>(allowed: readonly T[]): (raw: unknown) => T | undefined {
  return (raw) => (typeof raw === "string" && (allowed as readonly string[]).includes(raw) ? (raw as T) : undefined);
}

// 回复某一条消息：输入框里先挂着引用（`useQuote`），发出去时拼成话前面的一段 Markdown 引用，气泡里再拆出来单独画。
import { useSyncExternalStore } from "react";
import { plainText } from "./plain-text.ts";

const MAX = 200;
const quotes = new Map<string, string>();
const listeners = new Set<() => void>();

/** 引用只留字、只留一行、最多 200 字（整条都是代码时留原文）：给人和 bot 认是哪一句，不重发整段。 */
export function quoteLine(text: string): string {
  const line = (plainText(text) || text).replace(/\s+/g, " ").trim();
  const chars = [...line];
  return chars.length > MAX ? `${chars.slice(0, MAX).join("")}…` : line;
}

export function setQuote(session: string, text: string | null) {
  const line = text && quoteLine(text);
  if (line) quotes.set(session, line);
  else quotes.delete(session);
  for (const listener of listeners) listener();
}

/** 开始回复某一句：挂上引用，光标进输入框。要在点击里直接调，iPhone 才肯弹键盘。 */
export function startReply(session: string, text: string) {
  setQuote(session, text);
  document.getElementById("composer-input")?.focus();
}

/** 这个会话的输入框正在回复哪一句；没有就是 undefined。 */
export function useQuote(session: string): string | undefined {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => quotes.get(session),
    () => undefined,
  );
}

export const withQuote = (quote: string, text: string) => `> ${quote}\n\n${text}`;

export function splitQuote(text: string): { quote?: string; text: string } {
  const match = /^> (.+)\n\n([\s\S]+)$/.exec(text);
  return match ? { quote: match[1], text: match[2]! } : { text };
}

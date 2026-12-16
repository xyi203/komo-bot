import type { ChatRow } from "@komo/protocol";
import { readStored, writeStored } from "../../lib/storage.ts";

/*
 * 各个 bot 上次开着哪段对话（docs/redesign-product.md §4.1）：搜索（⌘K）里点 bot 时接着那段，不总是掉回主对话。
 * 侧栏的 bot 行不用它：2026-12-16 起 bot 行就是主对话，点它一律进主对话（layout/tree.ts 的 botRowLink）。
 * 只记支线，没有记录就是主对话；worker、定时会话不算对话，不记。存在这个浏览器里，各设备各记各的。
 */
const KEY = "komo.bots.lastChat";

type LastChats = Readonly<Record<string, string>>;

function parse(raw: unknown): LastChats | undefined {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return undefined;
  return Object.fromEntries(Object.entries(raw).filter((entry): entry is [string, string] => typeof entry[1] === "string"));
}

export const readLastChats = (): LastChats => readStored(KEY, parse, {});

/** 记下这个 bot 现在开着的对话；`chat` 不给是主对话。 */
export function rememberChat(bot: string, chat?: string): void {
  const all = readLastChats();
  if (all[bot] === chat) return;
  const { [bot]: _, ...rest } = all;
  writeStored(KEY, JSON.stringify(chat ? { ...rest, [bot]: chat } : rest));
}

/**
 * 点这个 bot 该回到哪段支线；`null` 是主对话。记着的那段已经归档、删掉或清单还没取到，回主对话；正开着那段时再点
 * bot 也去主对话，不然点了没反应。
 */
export function resumeChat(bot: string, last: LastChats, chats: readonly ChatRow[] | undefined, pathname: string): string | null {
  const id = last[bot];
  if (!id || pathname === `/sessions/${id}`) return null;
  return chats?.some((chat) => chat.id === id && chat.bot === bot && !chat.main) ? id : null;
}

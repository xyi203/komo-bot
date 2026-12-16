// 事件按类型失效侧栏 / 右栏的映射（纯逻辑，不碰 Query 客户端，node 测试直接跑）。
import { keys } from "./keys.ts";

/** 一条失效：`exact` 只认这一个 key；否则按前缀，`predicate` 再筛。 */
export interface SideKey {
  queryKey: readonly unknown[];
  exact?: boolean;
  predicate?: (key: readonly unknown[]) => boolean;
}

const BOT_LIST: SideKey = { queryKey: keys.bots, exact: true };
const LIVE_CHATS: SideKey = {
  queryKey: ["bots", "chats"],
  predicate: (key) => !(key[3] as { archived?: boolean } | undefined)?.archived,
};
const SESSIONS: SideKey = { queryKey: keys.sessions.all };
const INTERVENTIONS: SideKey = { queryKey: keys.interventions };
const MATTERS: SideKey = { queryKey: keys.matters };
const AUTOMATIONS: SideKey = { queryKey: keys.automations };
const MONITORS: SideKey = { queryKey: keys.monitors };
const ACTIVITY: SideKey = { queryKey: keys.activity };
const WORKERS: SideKey = { queryKey: keys.workers };
const BOT_ACTIVITY: SideKey = { queryKey: ["bots", "activity"] };
const RECEIPTS: SideKey = { queryKey: ["run-receipts"] };
const RUN_RECORDS: SideKey = { queryKey: ["run-records"] };

/**
 * 说话类事件（用户 / 助手的话、投进来的话、记忆）只改「最后一句与在跑」：bot 列表这一个 key（不连带 `bots` 前缀下的
 * 设置、已归档、开场白、文档）、没归档的对话列表、会话列表。
 */
export const SIDE_TALK: readonly SideKey[] = [BOT_LIST, LIVE_CHATS, SESSIONS];

/**
 * 一个工具调用（或脚本里的一个子调用）做完：这一轮中途可能挂了监听、建了定时、派了 worker、改了事项。
 * 「等待中」角标、侧栏 worker 行、动态「追踪中」、派出的 worker（会话列表里的 kids）不等这一轮结束就重取。
 */
export const SIDE_TOOL: readonly SideKey[] = [AUTOMATIONS, MONITORS, WORKERS, ACTIVITY, BOT_ACTIVITY, MATTERS, SESSIONS];

/**
 * Run 的进展（`run.*`）：说话与工具两档的并集，再加介入（停住等你）。这些别处有各自的轮询，这里让当前会话
 * 自己引起的变化不必等下一拍。
 */
export const SIDE_RUN: readonly SideKey[] = [...SIDE_TALK, INTERVENTIONS, ...SIDE_TOOL.filter((key) => !SIDE_TALK.includes(key))];

/** 这条事件要不要重取侧栏 / 右栏、重取哪一档；跟这些无关的（工具开始、思考……）回 `undefined`。 */
export function sideScope(type: string): readonly SideKey[] | undefined {
  if (type.startsWith("run.")) return SIDE_RUN;
  if (type === "tool.result") return SIDE_TOOL;
  if (/^(memory\.|message\.user$|message\.assistant$|host\.note$|line\.reply$)/.test(type)) return SIDE_TALK;
  return undefined;
}

/** 全局流断开又连上、游标续不上（`resync`）：侧栏、右栏、动态与回执全部重取。 */
export const SIDE_ALL: readonly SideKey[] = [
  BOT_LIST, LIVE_CHATS, SESSIONS, INTERVENTIONS, MATTERS, AUTOMATIONS, MONITORS, ACTIVITY, WORKERS, BOT_ACTIVITY, RECEIPTS, RUN_RECORDS,
];

const GLOBAL_RUN: readonly SideKey[] = [BOT_LIST, LIVE_CHATS, SESSIONS, INTERVENTIONS, WORKERS, ACTIVITY, BOT_ACTIVITY, RECEIPTS, RUN_RECORDS];
const GLOBAL_WORKERS: readonly SideKey[] = [WORKERS, ACTIVITY, BOT_ACTIVITY, RECEIPTS, SESSIONS];
const GLOBAL_MONITORS: readonly SideKey[] = [MONITORS, ACTIVITY, MATTERS];
const GLOBAL_AUTOMATIONS: readonly SideKey[] = [AUTOMATIONS, ACTIVITY, RECEIPTS, MATTERS];
const GLOBAL_ITEMS: readonly SideKey[] = [MATTERS, ACTIVITY];

/**
 * 全局流的一帧要重取哪些（`kind` 见 `GlobalChange`）。Run 帧不连带监听 / 定时 / 事项：那几样各有自己的帧，
 * 别的会话跑一轮不必把它们也重取一遍。读不懂的 `kind`（更新的 Gateway）回 `undefined`。
 */
export function globalScope(frame: { kind: string }): readonly SideKey[] | undefined {
  switch (frame.kind) {
    case "run":
      return GLOBAL_RUN;
    case "talk":
      return SIDE_TALK;
    case "workers":
      return GLOBAL_WORKERS;
    case "monitors":
      return GLOBAL_MONITORS;
    case "automations":
      return GLOBAL_AUTOMATIONS;
    case "items":
      return GLOBAL_ITEMS;
    case "resync":
      return SIDE_ALL;
    default:
      return undefined;
  }
}

/** 两档合起来（400 ms 合并期间先后来了不同档的事件）：按同一个对象去重，先来的在前。 */
export function mergeScope(current: readonly SideKey[], next: readonly SideKey[]): readonly SideKey[] {
  const extra = next.filter((key) => !current.includes(key));
  return extra.length === 0 ? current : [...current, ...extra];
}

const FINISHED = new Set(["completed", "failed", "uncertain"]);

/**
 * 脚本里的子调用（`nested_calls` 帧）有没有新做完的：`seen` 记着这个外层调用里已经算过的子调用 id（会被改），
 * 有新做完的回 `true`。一个脚本里先 `komo monitor start` 再干别的，不必等整段脚本的 `tool.result`。
 */
export function nestedFinished(seen: Set<string>, calls: readonly unknown[]): boolean {
  let fresh = false;
  for (const call of calls) {
    const { id, state } = (call ?? {}) as { id?: unknown; state?: unknown };
    if (typeof id !== "string" || typeof state !== "string" || !FINISHED.has(state) || seen.has(id)) continue;
    seen.add(id);
    fresh = true;
  }
  return fresh;
}

import type { BotRow } from "@komo/protocol";
import { botKeyOf } from "./paths.ts";

/*
 * 侧栏里 bot 行指向哪、算不算选中（纯函数，测试在 tree.test.ts）。
 */

/**
 * 点 bot 行去哪：一律这个 bot 的主对话（`/bots/$id`）。2026-12-16 用户定：展开层里不再有「主对话」一行，bot 行就是它；
 * 不再回到上次开着的支线。
 */
export function botRowLink(bot: string) {
  return { to: "/bots/$id", params: { id: bot } } as const;
}

/** 开着的是不是这个 bot 的主对话（`/bots/$id` 或主会话的 `/sessions/$id`）：是的话 bot 行算选中（高亮、aria-current）。设置等子页不算。 */
export function onMainChat(pathname: string, bot: string, mainSession: string): boolean {
  const path = pathname.replace(/\/$/, "");
  if (path === "/sessions/" + mainSession) return true;
  return botKeyOf(path) === bot && path.split("/").length === 3;
}

/** 置顶的和其余的。没设过、或旧 Gateway 不带这个字段时，只有默认 bot 置顶。置顶的位置要稳：默认 bot 在前，其余按名字，不随谁刚说过话而动；其余的照服务端的次序。 */
export function splitPinned(bots: readonly BotRow[]): { pinned: BotRow[]; others: BotRow[] } {
  const isPinned = (bot: BotRow) => bot.pinned ?? bot.default;
  return {
    pinned: bots.filter(isPinned).sort((a, b) => Number(b.default) - Number(a.default) || a.name.localeCompare(b.name) || a.id.localeCompare(b.id)),
    others: bots.filter((bot) => !isPinned(bot)),
  };
}

import type { ReplyCard } from "@komo/protocol";
import type { Item } from "./model";

// 同一条待处理建议在对话里只出现一处（docs/redesign-product.md §4.2、§4.3）：已加载的消息里有建议卡带着它，就在卡片原地「采纳 / 不用了」；
// 主对话末尾的「待处理的建议」只列没有卡片承载的（历史只取了尾部、卡片还没加载到，或建议不来自任何卡片）。

export type SuggestionsCard = Extract<ReplyCard, { type: "suggestions" }>;

/**
 * 这条投进来的话在对话里画成的建议卡（reply.tsx 按它画）：整理记忆 / 改身份说明的回执下面挂的那张，或主动看看投进来的建议卡。
 * 别的种类即使带了 card 也不画，所以不算承载。
 */
export function suggestionsCardOf(item: Extract<Item, { kind: "reply" }>): SuggestionsCard | undefined {
  const card = item.card;
  if (card?.type !== "suggestions") return undefined;
  if (item.reply === "card") return card;
  if (item.reply === "receipt" && (item.receipt?.type === "tidy_up" || item.receipt?.type === "soul")) return card;
  return undefined;
}

/** 已加载的消息里由这个 bot 的建议卡承载的建议 id（卡片按 `card.bot` 取建议，别的 bot 的卡不算）。 */
export function carriedSuggestionIds(items: readonly Item[], bot: string): Set<string> {
  const ids = new Set<string>();
  for (const item of items) {
    if (item.kind !== "reply") continue;
    const card = suggestionsCardOf(item);
    if (card && card.bot === bot) for (const id of card.ids) ids.add(id);
  }
  return ids;
}

/** 末尾那块要列的：还待处理、且没有卡片承载的建议。 */
export function uncarriedPending<T extends { id: string; status: string }>(suggestions: readonly T[], carried: ReadonlySet<string>): T[] {
  return suggestions.filter((suggestion) => suggestion.status === "pending" && !carried.has(suggestion.id));
}

import assert from "node:assert/strict";
import test from "node:test";
import type { Item } from "./model.ts";
import { carriedSuggestionIds, suggestionsCardOf, uncarriedPending } from "./suggestion-cards.ts";

type Reply = Extract<Item, { kind: "reply" }>;
const reply = (id: string, extra: Partial<Reply>): Reply => ({ kind: "reply", id, text: "x", at: "2026-12-13T00:00:00Z", ...extra });
const card = (ids: string[], bot = "assistant") => ({ type: "suggestions", bot, ids }) as Reply["card"];
const tidy = { type: "tidy_up", bot: "assistant", documents: [] } as unknown as Reply["receipt"];

test("整理记忆回执与建议卡里的建议算承载，别的消息带 card 不算", () => {
  const items: Item[] = [
    reply("r1", { reply: "receipt", receipt: tidy, card: card(["s1", "s2"]) }),
    reply("r2", { reply: "card", card: card(["s3"]) }),
    reply("r3", { reply: "routine_result", card: card(["s4"]) }),
    reply("r4", { reply: "card", card: card(["s5"], "other") }),
    { kind: "user", id: "u1", text: "hi", at: "2026-12-13T00:00:00Z" },
  ];
  assert.deepEqual([...carriedSuggestionIds(items, "assistant")].sort(), ["s1", "s2", "s3"]);
  assert.equal(suggestionsCardOf(items[2] as Reply), undefined);
});

test("末尾只列没被卡片承载的待处理建议；全被承载时为空", () => {
  const all = [
    { id: "s1", status: "pending" },
    { id: "s2", status: "accepted" },
    { id: "s9", status: "pending" },
  ];
  assert.deepEqual(uncarriedPending(all, new Set(["s1", "s2"])).map((s) => s.id), ["s9"]);
  assert.deepEqual(uncarriedPending(all, new Set(["s1", "s9"])), []);
  // 卡片还没加载到（历史只取了尾部）：都留在末尾
  assert.deepEqual(uncarriedPending(all, new Set()).map((s) => s.id), ["s1", "s9"]);
});

import assert from "node:assert/strict";
import test from "node:test";
import type { BotRow } from "@komo/protocol";
import { botRowLink, onMainChat, splitPinned } from "./tree.ts";

test("bot 行指向主对话：一律 /bots/$id，不回上次开着的支线", () => {
  assert.deepEqual(botRowLink("a"), { to: "/bots/$id", params: { id: "a" } });
});

test("在主对话时 bot 行算选中：/bots/$id 与主会话的 /sessions/$id；支线、worker、设置页、别的 bot 不算", () => {
  assert.equal(onMainChat("/bots/a", "a", "main-a"), true);
  assert.equal(onMainChat("/bots/a/", "a", "main-a"), true);
  assert.equal(onMainChat("/sessions/main-a", "a", "main-a"), true);
  assert.equal(onMainChat("/sessions/side-1", "a", "main-a"), false);
  assert.equal(onMainChat("/sessions/worker-1", "a", "main-a"), false);
  assert.equal(onMainChat("/bots/a/settings", "a", "main-a"), false);
  assert.equal(onMainChat("/bots/b", "a", "main-a"), false);
  assert.equal(onMainChat("/bots", "a", "main-a"), false);
  assert.equal(onMainChat("/automations", "a", "main-a"), false);
});

test("置顶：没设过时只有默认 bot；默认 bot 在前、其余按名字，不跟着服务端的活动次序；一个都不置顶也行", () => {
  const row = (id: string, more: Partial<BotRow> = {}) => ({ id, name: id, default: false, ...more }) as BotRow;
  const ids = (bots: BotRow[]) => {
    const { pinned, others } = splitPinned(bots);
    return [pinned.map((bot) => bot.id), others.map((bot) => bot.id)];
  };
  assert.deepEqual(ids([row("z"), row("main", { default: true }), row("a")]), [["main"], ["z", "a"]]);
  assert.deepEqual(ids([row("z", { pinned: true }), row("b"), row("a", { pinned: true }), row("main", { default: true, pinned: true })]), [["main", "a", "z"], ["b"]]);
  assert.deepEqual(ids([row("main", { default: true, pinned: false }), row("a", { pinned: false })]), [[], ["main", "a"]]);
});

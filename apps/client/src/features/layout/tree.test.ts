import assert from "node:assert/strict";
import test from "node:test";
import { botRowLink, onMainChat } from "./tree.ts";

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

import assert from "node:assert/strict";
import test from "node:test";
import { keys } from "./keys.ts";
import { globalScope, mergeScope, nestedFinished, SIDE_ALL, SIDE_RUN, SIDE_TALK, SIDE_TOOL, sideScope, type SideKey } from "./side-scope.ts";

const has = (scope: readonly SideKey[] | undefined, key: readonly unknown[]) =>
  !!scope?.some((entry) => JSON.stringify(entry.queryKey) === JSON.stringify(key));

test("run.* 按最宽一档：说话、工具两档的并集再加介入", () => {
  for (const type of ["run.started", "run.completed", "run.failed", "run.waiting"]) assert.equal(sideScope(type), SIDE_RUN);
  for (const key of [...SIDE_TALK, ...SIDE_TOOL]) assert.ok(SIDE_RUN.includes(key));
  assert.ok(has(SIDE_RUN, keys.interventions));
  assert.equal(new Set(SIDE_RUN).size, SIDE_RUN.length, "不重复");
});

test("工具做完：失效等待中（监听）、worker、动态、bot 活动、会话列表，不动 bot 列表与对话列表", () => {
  assert.equal(sideScope("tool.result"), SIDE_TOOL);
  for (const key of [keys.jobs, keys.workers, keys.activity, ["bots", "activity"], keys.sessions.all]) {
    assert.ok(has(SIDE_TOOL, key), JSON.stringify(key));
  }
  assert.ok(!has(SIDE_TOOL, keys.bots));
  assert.ok(!has(SIDE_TOOL, ["bots", "chats"]));
  assert.ok(!has(SIDE_TOOL, keys.interventions));
});

test("说话类事件只动 bot 列表这一个 key、没归档的对话、会话列表", () => {
  for (const type of ["message.user", "message.assistant", "host.note", "line.reply", "memory.retained"]) assert.equal(sideScope(type), SIDE_TALK);
  const bots = SIDE_TALK.find((entry) => entry.queryKey === keys.bots);
  assert.equal(bots?.exact, true);
  const chats = SIDE_TALK.find((entry) => JSON.stringify(entry.queryKey) === JSON.stringify(["bots", "chats"]));
  assert.equal(chats?.predicate?.(["bots", "chats", "b1", { archived: true }]), false);
  assert.equal(chats?.predicate?.(["bots", "chats", "b1", { archived: false }]), true);
  assert.equal(chats?.predicate?.(["bots", "chats", "b1"]), true);
  assert.ok(!has(SIDE_TALK, keys.jobs));
});

test("工具开始、思考等不失效", () => {
  for (const type of ["tool.started", "message.thinking", "message.assistant.delta", "compaction.done", "run"]) assert.equal(sideScope(type), undefined);
});

test("合并期间来过几档就取并集，同一个 key 不重复", () => {
  const merged = mergeScope(SIDE_TALK, SIDE_TOOL);
  for (const key of [...SIDE_TALK, ...SIDE_TOOL]) assert.ok(merged.includes(key));
  assert.equal(new Set(merged).size, merged.length);
  assert.equal(mergeScope(SIDE_RUN, SIDE_TOOL), SIDE_RUN, "已经包含就原样返回");
  assert.deepEqual(mergeScope([], SIDE_TALK), SIDE_TALK);
});

test("子调用新做完才算：已算过的、还在跑的不算", () => {
  const seen = new Set<string>();
  assert.equal(nestedFinished(seen, [{ id: "c1", state: "started" }]), false);
  assert.equal(nestedFinished(seen, [{ id: "c1", state: "completed" }, { id: "c2", state: "planned" }]), true);
  assert.equal(nestedFinished(seen, [{ id: "c1", state: "completed" }, { id: "c2", state: "started" }]), false);
  assert.equal(nestedFinished(seen, [{ id: "c1", state: "completed" }, { id: "c2", state: "failed" }]), true);
  assert.equal(nestedFinished(seen, [{ id: "c3", state: "uncertain" }]), true);
  assert.equal(nestedFinished(seen, [null, { state: "completed" }, { id: 4, state: "completed" }]), false);
});


test("全局流：Run 帧连带会话、对话、worker、动态、回执，不动监听 / 定时 / 事项；清单帧各管各的；resync 全取；读不懂的不取", () => {
  const run = globalScope({ kind: "run" });
  for (const key of [keys.sessions.all, keys.workers, keys.activity, ["bots", "activity"], ["run-receipts"], ["run-records"]]) assert.ok(has(run, key), JSON.stringify(key));
  assert.ok(!has(run, keys.jobs));
  assert.ok(has(globalScope({ kind: "jobs" }), keys.jobs));
  assert.ok(has(globalScope({ kind: "automations" }), ["bots", "activity"]));
  assert.ok(has(globalScope({ kind: "workers" }), keys.workers));
  assert.equal(globalScope({ kind: "talk" }), SIDE_TALK);
  assert.equal(globalScope({ kind: "resync" }), SIDE_ALL);
  for (const key of [keys.jobs, keys.workers, keys.activity, keys.sessions.all]) assert.ok(has(SIDE_ALL, key), JSON.stringify(key));
  assert.equal(globalScope({ kind: "something_new" }), undefined);
});

test("卡片变化走 items 帧：bot 活动与 bot 列表一起重取", () => {
  const scope = globalScope({ kind: "items" });
  assert.ok(has(scope, ["bots", "activity"]));
  assert.ok(has(scope, keys.bots));
});

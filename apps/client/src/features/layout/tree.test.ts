import assert from "node:assert/strict";
import test from "node:test";
import type { TaskSummary } from "@komo/protocol";
import { botTree, finishedWorker, visibleWorkers } from "./tree.ts";

const w = (session: string, dispatched_by: string | undefined, state: TaskSummary["state"], outcome?: TaskSummary["outcome"], extra: Partial<TaskSummary> = {}) =>
  ({ session, dispatched_by, state, outcome, source: "dispatched", title: session, ...extra }) as TaskSummary;

test("平铺成一层：主对话的、支线的、没处挂的各归各，做完的统一收到底部", () => {
  const workers = [
    w("a", "main", "running"),
    w("b", "side1", "waiting"),
    w("c", "main", "returned", "done"),
    w("d", "elsewhere", "running"),
    w("e", undefined, "running"),
    w("f", "side1", "returned", "done"),
  ];
  const tree = botTree(workers, "main", ["side1", "side2"]);
  assert.deepEqual(tree.main.map((x) => x.session), ["a"]);
  assert.deepEqual(tree.sides.get("side1")!.map((x) => x.session), ["b"]);
  assert.deepEqual(tree.sides.get("side2"), []);
  assert.deepEqual(tree.loose.map((x) => x.session), ["d", "e"]);
  assert.deepEqual(tree.finished.map((x) => x.session), ["c", "f"]);
  // 一个都不丢
  const all = [...tree.main, ...tree.sides.get("side1")!, ...tree.loose, ...tree.finished];
  assert.equal(all.length, workers.length);
});

test("没做完 / 受阻的不算完成，留在上面看得见", () => {
  assert.equal(finishedWorker({ state: "returned", outcome: "not_completed" }), false);
  assert.equal(finishedWorker({ state: "idle", outcome: "blocked" }), false);
  assert.equal(finishedWorker({ state: "returned", outcome: "done" }), true);
  assert.equal(finishedWorker({ state: "idle" }), true);
  assert.equal(finishedWorker({ state: "running" }), false);
  assert.equal(finishedWorker({ state: "waiting" }), false);
});

test("主动看看、watchdog 与非派出的会话不进侧栏", () => {
  const list = [w("a", "m", "running"), w("b", "m", "running", undefined, { title: " 主动看看 " }), w("c", "m", "running", undefined, { source: "cron" as TaskSummary["source"] })];
  assert.deepEqual(visibleWorkers(list).map((x) => x.session), ["a"]);
});

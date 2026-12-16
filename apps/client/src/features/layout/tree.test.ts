import assert from "node:assert/strict";
import test from "node:test";
import type { TaskSummary } from "@komo/protocol";
import { botRowLink, botTree, finishedWorker, onMainChat, visibleWorkers } from "./tree.ts";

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

test("主对话没有单独一行：它派出的 worker 和支线、没处挂的同在展开层，全量平铺不丢", () => {
  const workers = [w("m1", "main", "running"), w("m2", "main", "waiting"), w("s", "side1", "running"), w("l", "other", "running")];
  const tree = botTree(workers, "main", ["side1"]);
  // 展开层里的次序：主对话的 worker 在最上面（原来挂在「主对话」行下），再是支线和它的 worker、没处挂的
  const shown = [...tree.main, ...tree.sides.get("side1")!, ...tree.loose].map((x) => x.session);
  assert.deepEqual(shown, ["m1", "m2", "s", "l"]);
});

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

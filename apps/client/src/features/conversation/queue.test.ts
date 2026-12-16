import assert from "node:assert/strict";
import test from "node:test";
import { liveLayout } from "./queue.ts";
import type { Turn } from "./model";

const turn = (run: string, status: Turn["status"], users = 0): Turn => ({
  kind: "turn",
  id: "t-" + run,
  run,
  users: Array.from({ length: users }, () => ({ text: "hi", at: "" })),
  process: [],
  answer: null,
  start: "",
  end: null,
  status,
  recall: [],
});

test("一轮在跑、两条排队：只有在跑的那一轮带加载指示，排队的轮不画", () => {
  const layout = liveLayout([turn("a", "done", 1), turn("b", "running", 1), turn("q1", "queued"), turn("q2", "queued")], [], true);
  assert.equal(layout.liveRun, "b");
  assert.equal(layout.tailMark, false);
  assert.deepEqual([...layout.hiddenRuns], ["q1", "q2"]);
  // 本页没有对应的气泡（别的设备发的、刷新过）：合成一行，条数不丢
  assert.equal(layout.unknownQueued, 2);
});

test("本页发的排队消息：气泡下写排队中，不再算进合并的那一行", () => {
  const pending = [
    { id: "p1", state: "sent" as const, run: "q1" },
    { id: "p2", state: "sent" as const, run: "q2" },
    { id: "p3", state: "sending" as const },
  ];
  const layout = liveLayout([turn("b", "running", 1), turn("q1", "queued"), turn("q2", "queued"), turn("q3", "queued")], pending, true);
  assert.deepEqual([...layout.queuedPending].sort(), ["p1", "p2"]);
  assert.equal(layout.unknownQueued, 1);
});

test("提交回来了但 run.queued 还没到：有一轮在跑就先算排队", () => {
  const layout = liveLayout([turn("b", "running", 1)], [{ id: "p1", state: "sent", run: "q9" }], true);
  assert.deepEqual([...layout.queuedPending], ["p1"]);
  assert.equal(layout.unknownQueued, 0);
});

test("没带 run 的气泡（老 Gateway）也算排队，但不和对不上的排队轮重复计数", () => {
  const layout = liveLayout([turn("b", "running", 1), turn("q1", "queued")], [{ id: "p1", state: "sent" }], true);
  assert.deepEqual([...layout.queuedPending], ["p1"]);
  assert.equal(layout.unknownQueued, 0);
});

test("空闲时发出、还没开跑：只是发送中，不标排队；它那一轮开跑了气泡也不标排队", () => {
  assert.equal(liveLayout([], [{ id: "p1", state: "sent", run: "r" }], false).queuedPending.size, 0);
  assert.equal(liveLayout([turn("r", "running")], [{ id: "p1", state: "sent", run: "r" }], true).queuedPending.size, 0);
});

test("没有一轮在跑：有 Run 在跑或有排队时，加载指示放末尾，只放一个", () => {
  assert.equal(liveLayout([], [], true).tailMark, true);
  const between = liveLayout([turn("a", "done", 1), turn("q1", "queued")], [], false);
  assert.equal(between.liveRun, null);
  assert.equal(between.tailMark, true);
  assert.equal(liveLayout([turn("a", "done", 1)], [], false).tailMark, false);
});

test("排队的轮已经有内容（不该有，防一手）就照常画", () => {
  const layout = liveLayout([turn("q1", "queued", 1)], [], false);
  assert.equal(layout.hiddenRuns.size, 0);
  assert.equal(layout.unknownQueued, 0);
});

test("好几轮同时在跑：只有最后一轮带指示", () => {
  assert.equal(liveLayout([turn("a", "running", 1), turn("b", "running", 1)], [], true).liveRun, "b");
});

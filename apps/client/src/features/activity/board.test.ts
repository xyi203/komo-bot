import assert from "node:assert/strict";
import test from "node:test";
import type { Matter, TaskSummary } from "@komo/protocol";
import { buildBoard, checkNote } from "./board.ts";
import { humanTime } from "./time.ts";

const matter = (id: string, fields: Partial<Matter> = {}): Matter => ({
  id, revision: 1, kind: "goal", title: id, state: "active", created_at: "2026-12-13T08:00:00Z", updated_at: "2026-12-13T08:00:00Z", ...fields,
});
function worker(session: string, fields: Partial<TaskSummary> = {}) {
  const task: TaskSummary = { session, handle: session, title: "构建", state: "returned", outcome: "done", source: "dispatched", monitors: 0, started_at: "2026-12-13T08:00:00Z", goals: [{ id: "a" }], ...fields };
  return { task };
}
const none = { wakes: [], monitors: [], kids: [] };

test("事项下的后台任务归进事项那一行：在跑的在前；结了的事项连同它的任务进已完成", () => {
  const rows = [worker("1", { ended_at: "2026-12-13T09:00:00Z" }), worker("2", { state: "running" }), worker("3", { goals: [{ id: "b" }] }), worker("2", { state: "running" })];
  const board = buildBoard({ matters: [matter("a"), matter("b", { state: "done", closed_at: "2026-12-13T10:00:00Z" })], workers: rows, waiting: none, monitors: [] });
  assert.deepEqual(board.tracked.groups.map((g) => [g.matter.id, g.workers.map((w) => w.task.session)]), [["a", ["2", "1"]]]);
  assert.deepEqual(board.done.groups.map((g) => [g.matter.id, g.workers.map((w) => w.task.session)]), [["b", ["3"]]]);
  assert.deepEqual([board.tracked.workers, board.done.workers], [[], []]);
});

test("没挂事项、挂多个事项或事项找不到的任务单列；结了的事项还有在跑的任务就留在追踪中", () => {
  const rows = [worker("1", { goals: undefined, state: "running" }), worker("2", { goals: [{ id: "a" }, { id: "b" }] }), worker("3", { goals: [{ id: "missing" }], outcome: "not_completed" }), worker("4", { goals: [{ id: "c" }], state: "waiting" }), worker("5", { state: "archived" })];
  const board = buildBoard({ matters: [matter("a"), matter("c", { state: "done" })], workers: rows, waiting: none, monitors: [] });
  assert.deepEqual(board.tracked.workers.map((w) => w.task.session), ["1"]);
  assert.deepEqual(new Set(board.done.workers.map((w) => w.task.session)), new Set(["2", "3"]));
  assert.deepEqual(board.tracked.groups.map((g) => g.matter.id).sort(), ["a", "c"]);
  assert.equal(board.done.groups.length, 0);
});

test("核对说明取最后一条 check 证据", () => {
  const ref = (note: string) => ({ reference: { kind: "check" as const, session: "s", run: "r", note }, provenance: "model_inference" as const, observed_at: "2026-12-13T08:00:00Z" });
  assert.equal(checkNote(matter("a", { evidence: [ref("一"), ref("二")] })), "二");
  assert.equal(checkNote(matter("a")), undefined);
});

test("时间写人话：刚刚、今天钟点、昨天、更早", () => {
  const now = new Date(2026, 11, 14, 19, 30);
  assert.equal(humanTime(new Date(2026, 11, 14, 19, 29, 30).toISOString(), now)?.kind, "now");
  assert.equal(humanTime(new Date(2026, 11, 14, 8, 0).toISOString(), now)?.kind, "today");
  assert.equal(humanTime(new Date(2026, 11, 13, 23, 0).toISOString(), now)?.kind, "yesterday");
  assert.equal(humanTime(new Date(2026, 11, 1).toISOString(), now)?.kind, "earlier");
  assert.equal(humanTime("bad", now), null);
});

test("结束的监听：关联了事项的挂进那个事项那一行，没关联的进已完成单列", () => {
  const ended = (handle: string) => ({ handle, title: "CI", session: "s", state: "ended", started_at: "2026-12-13T08:00:00Z", ended_at: "2026-12-13T09:00:00Z", deadline: "2026-12-13T10:00:00Z", command: "ci", detached: false });
  const linked = matter("a", { state: "done", closed_at: "2026-12-13T10:00:00Z", triggers: [{ kind: "monitor", session: "s", monitor: "m1" }] as Matter["triggers"] });
  const board = buildBoard({ matters: [linked], workers: [], waiting: none, monitors: [ended("#m1"), ended("#m2")] });
  assert.deepEqual(board.tracked.groups, []);
  assert.deepEqual(board.done.groups[0]?.monitors.map((x) => x.handle), ["#m1"]);
  assert.deepEqual(board.done.monitors.map((x) => x.handle), ["#m2"]);
});

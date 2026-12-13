import assert from "node:assert/strict";
import test from "node:test";
import type { TaskSummary } from "@komo/protocol";
import { groupWorkers } from "./progress.ts";

const titles = new Map([["a", "发布"], ["b", "发布"]]);
function worker(session: string, fields: Partial<TaskSummary> = {}) {
  const task: TaskSummary = {
    session, handle: session, title: "构建", state: "returned", source: "dispatched", monitors: 0,
    started_at: "2026-12-13T08:00:00Z", goals: [{ id: "a" }], ...fields,
  };
  return { task };
}

test("同一事项跨会话只展示一条近期进度，优先展示正在运行的任务", () => {
  const active = worker("1", { state: "running", goals: [{ id: "a" }, { id: "a" }] });
  const finished = worker("2", { ended_at: "2026-12-13T09:00:00Z" });
  const result = groupWorkers([active, finished, active, worker("3", { state: "archived" }), worker("4")], new Set(["4"]), titles);
  assert.deepEqual(result.singles, []);
  assert.deepEqual(result.progress, [{ id: "a", title: "发布", latest: active, time: active.task.started_at, running: 1, ended: 1 }]);
  assert.equal(groupWorkers([finished, worker("5")], new Set(), titles).progress[0].latest, finished);
});

test("失败、阻塞、等待、同名不同事项和归属不明的任务保留独立入口", () => {
  const rows = [
    worker("1"), worker("2", { outcome: "blocked" }), worker("3", { outcome: "not_completed" }),
    worker("4", { state: "waiting" }), worker("5", { goals: [{ id: "b" }] }), worker("6", { goals: undefined }),
    worker("7", { goals: [{ id: "a" }, { id: "b" }] }), worker("8", { goals: [{ id: "missing" }] }),
  ];
  const result = groupWorkers(rows, new Set(), titles);
  assert.deepEqual(result.progress, []);
  assert.deepEqual(new Set(result.singles), new Set(rows));
});

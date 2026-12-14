import assert from "node:assert/strict";
import test from "node:test";
import type { AutomationSummary, Matter, MonitorSummary, SessionSummary, TaskSummary } from "@komo/protocol";
import { buildBoard } from "./board.ts";
import { waitingFor } from "./waiting.ts";

const at = "2026-12-14T10:00:00Z";
const live = (s: SessionSummary) => s.state === "active" && s.current_state !== undefined;
const session = (id: string, home: string, fields: Partial<SessionSummary> = {}): SessionSummary => ({
  session: id, title: "t", state: "active", applied_seq: 0, created_at: at, updated_at: at, kind: "task", home, task: id, hidden: false, current_state: "running", ...fields,
});
const monitor = (handle: string, owner: string, state = "running"): MonitorSummary => ({
  handle, title: "CI", session: owner, state, started_at: at, deadline: at, command: "ci", detached: false,
});
const wake = (id: string, owner: string, fields: Partial<AutomationSummary> = {}): AutomationSummary => ({
  id, kind: "once", title: "提醒", schedule: at, state: "pending", session: owner, ...fields,
});
const matter = (id: string, fields: Partial<Matter> = {}): Matter => ({
  id, revision: 1, kind: "goal", title: id, state: "active", created_at: at, updated_at: at, ...fields,
});

const sources = {
  automations: [wake("w1", "chat"), wake("w2", "other", { item: "goal" }), wake("w3", "chat", { state: "fired" }), wake("w4", "chat", { kind: "every" })],
  monitors: [monitor("#73t4nc", "chat"), monitor("#m2", "other"), monitor("#m3", "chat", "ended")],
  sessions: [session("7vxdsi", "chat"), session("k2", "other"), session("k3", "chat", { current_state: undefined }), session("n1", "chat", { kind: "normal" })],
};

test("对话的「等待中」只取本会话：待触发的一次性定时、活着的监听、没交回的后台任务", () => {
  const mine = waitingFor(sources, live, "chat");
  assert.deepEqual(mine.wakes.map((x) => x.id), ["w1"]);
  assert.deepEqual(mine.monitors.map((x) => x.handle), ["#73t4nc"]);
  assert.deepEqual(mine.kids.map((x) => x.session), ["7vxdsi"]);
});

test("任何一段对话「等待中」的每一条都出现在动态的「追踪中」", () => {
  const all = waitingFor(sources, live);
  const workers = [{ task: { session: "7vxdsi", handle: "7vxdsi", title: "动态", state: "returned", source: "dispatched", monitors: 0, started_at: at, goals: [{ id: "goal" }] } as TaskSummary }];
  const board = buildBoard({ matters: [matter("goal", { triggers: [{ kind: "monitor", session: "other", monitor: "m2" }] }), matter("old", { state: "done", closed_at: at })], workers, waiting: all, monitors: sources.monitors });
  const { tracked } = board;
  const shown = {
    wakes: new Set([...tracked.wakes, ...tracked.groups.flatMap((g) => g.wakes)].map((x) => x.id)),
    monitors: new Set([...tracked.monitors, ...tracked.groups.flatMap((g) => g.monitors)].map((x) => x.handle)),
    sessions: new Set([...tracked.kids.map((x) => x.session), ...[...tracked.workers, ...tracked.groups.flatMap((g) => g.workers)].map((w) => w.task.session)]),
  };
  for (const chat of ["chat", "other"]) {
    const mine = waitingFor(sources, live, chat);
    for (const x of mine.wakes) assert.ok(shown.wakes.has(x.id), "定时 " + x.id);
    for (const x of mine.monitors) assert.ok(shown.monitors.has(x.handle), "监听 " + x.handle);
    for (const x of mine.kids) assert.ok(shown.sessions.has(x.session), "后台任务 " + x.session);
  }
  // 挂事项的归进事项那一行，不再单列；结束的监听进已完成
  const goal = tracked.groups.find((g) => g.matter.id === "goal");
  assert.deepEqual(goal?.wakes.map((x) => x.id), ["w2"]);
  assert.deepEqual(goal?.monitors.map((x) => x.handle), ["#m2"]);
  assert.deepEqual(goal?.workers.map((w) => w.task.session), ["7vxdsi"]);
  assert.ok(!tracked.workers.length && !tracked.monitors.some((x) => x.handle === "#m2"));
  assert.deepEqual(board.done.monitors.map((x) => x.handle), ["#m3"]);
  assert.deepEqual(board.done.groups.map((g) => g.matter.id), ["old"]);
});

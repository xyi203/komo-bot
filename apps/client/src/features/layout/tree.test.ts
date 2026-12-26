import assert from "node:assert/strict";
import test from "node:test";
import type { TaskSummary } from "@komo/protocol";
import { botRowLink, finishedWorker, flatSingleWorkers, onMainChat, visibleWorkers } from "./tree.ts";

const w = (session: string, dispatched_by: string | undefined, state: TaskSummary["state"], outcome?: TaskSummary["outcome"], extra: Partial<TaskSummary> = {}) =>
  ({ session, dispatched_by, state, outcome, source: "dispatched", title: session, ...extra }) as TaskSummary;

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

test("主动看看、watchdog 与非派出的会话不列", () => {
  const list = [w("a", "m", "running"), w("b", "m", "running", undefined, { title: " 主动看看 " }), w("c", "m", "running", undefined, { source: "cron" as TaskSummary["source"] })];
  assert.deepEqual(visibleWorkers(list).map((x) => x.session), ["a"]);
});

test("资料页里的任务：过滤隐藏项，按等你处理 → 运行中 → 没做完 → 已完成排序，同档按最近时间倒序", () => {
  const list = [
    w("done-old", "main", "returned", "done", { ended_at: "2026-12-20T08:00:00Z" }),
    w("run-old", "side1", "running", undefined, { started_at: "2026-12-20T09:00:00Z" }),
    w("wait-1", "other", "waiting", undefined, { started_at: "2026-12-20T07:00:00Z" }),
    w("failed-1", "main", "returned", "not_completed", { ended_at: "2026-12-20T10:00:00Z" }),
    w("run-new", "main", "running", undefined, { started_at: "2026-12-20T11:00:00Z" }),
    w("done-new", "side1", "idle", undefined, { ended_at: "2026-12-20T12:00:00Z" }),
    w("hidden", "main", "waiting", undefined, { title: "watchdog" }),
    w("cron", "main", "running", undefined, { source: "cron" as TaskSummary["source"] }),
  ];
  assert.deepEqual(
    flatSingleWorkers(list).map((x) => x.session),
    ["wait-1", "run-new", "run-old", "failed-1", "done-new", "done-old"],
  );
});

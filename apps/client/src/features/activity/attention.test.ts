import assert from "node:assert/strict";
import test from "node:test";
import type { InterventionSummary, MatterActivity, MonitorSummary } from "@komo/protocol";
import { matchesMonitor } from "../goals/waits.ts";
import { itemIssues, pendingSessions } from "./attention.ts";

const created_at = "2026-12-13T10:00:00Z";
const issue = (session: string, handle: string): InterventionSummary => ({
  session, handle, created_at, question: "重试？", kind: "blocked", verdicts: ["resolve", "abandon"],
});

test("同一会话的事项问题和多条故障只隐藏一行后台任务，独立问题仍可答复", () => {
  const question = { id: "q1", author: "agent:one", kind: "question" as const, body: "继续吗？", created_at };
  const pending = pendingSessions({
    asks: [{ title: "部署", matter: "a", question: { ...question, session: "one" } }, { title: "确认", matter: "b", question }],
    interventions: [issue("one", "1"), issue("one", "2"), issue("two", "3")],
  });
  assert.deepEqual([...pending], ["one", "two"]);
});

test("事项只显示相关活动的未处理故障，多条故障保留各自的操作", () => {
  const activity: MatterActivity[] = [{
    task: { session: "one", handle: "abc", title: "构建", source: "dispatched", state: "waiting", monitors: 0, started_at: created_at },
    waiting: { chat: "main", handle: "1" },
  }];
  const pending = [issue("one", "1"), issue("two", "3"), issue("one", "2")];
  assert.deepEqual(itemIssues(activity, pending).map((item) => item.handle), ["1", "2"]);
  assert.deepEqual(itemIssues(activity, []), []);
});

test("后台命令按会话与短号关联，不能串到其他会话或定时任务", () => {
  const monitor: MonitorSummary = {
    session: "one", handle: "#abc", title: "CI", command: "ci", started_at: created_at,
    deadline: created_at, state: "running", detached: false,
  };
  assert.ok(matchesMonitor({ kind: "monitor", session: "one", monitor: "abc" }, monitor));
  assert.ok(!matchesMonitor({ kind: "monitor", session: "two", monitor: "abc" }, monitor));
  assert.ok(!matchesMonitor({ kind: "wake", session: "one", wake: "abc" }, monitor));
});

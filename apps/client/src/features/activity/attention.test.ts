import assert from "node:assert/strict";
import test from "node:test";
import type { InterventionSummary, MatterActivity } from "@komo/protocol";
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
    task: { session: "one", handle: "abc", title: "构建", source: "dispatched", state: "waiting", jobs: 0, started_at: created_at },
    waiting: { chat: "main", handle: "1" },
  }];
  const pending = [issue("one", "1"), issue("two", "3"), issue("one", "2")];
  assert.deepEqual(itemIssues(activity, pending).map((item) => item.handle), ["1", "2"]);
  assert.deepEqual(itemIssues(activity, []), []);
});

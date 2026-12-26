import assert from "node:assert/strict";
import test from "node:test";
import type { InterventionSummary, ItemActivity } from "@komo/protocol";
import { itemIssues } from "./attention.ts";

const created_at = "2026-12-13T10:00:00Z";
const issue = (session: string, handle: string): InterventionSummary => ({
  session, handle, created_at, question: "重试？", kind: "blocked", verdicts: ["resolve", "abandon"],
});

test("事项只显示相关活动的未处理故障，多条故障保留各自的操作", () => {
  const activity: ItemActivity[] = [{
    task: { session: "one", handle: "abc", title: "构建", source: "dispatched", state: "waiting", jobs: 0, started_at: created_at },
    waiting: { chat: "main", handle: "1" },
  }];
  const pending = [issue("one", "1"), issue("two", "3"), issue("one", "2")];
  assert.deepEqual(itemIssues(activity, pending).map((item) => item.handle), ["1", "2"]);
  assert.deepEqual(itemIssues(activity, []), []);
});

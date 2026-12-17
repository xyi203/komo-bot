import assert from "node:assert/strict";
import test from "node:test";
import type { MatterStatus } from "@komo/protocol";
import { attentionMatterId, displayTone } from "../goals/status.ts";

test("displayTone: needs_you 琥珀，结案灰，其余默认", () => {
  const cases: Array<[MatterStatus | undefined, "wait" | "off" | undefined]> = [
    [undefined, undefined],
    ["planned", undefined],
    ["in_progress", undefined],
    ["waiting", undefined],
    ["needs_you", "wait"],
    ["done", "off"],
    ["canceled", "off"],
  ];
  for (const [status, expected] of cases) {
    assert.equal(displayTone(status), expected, `status=${status}`);
  }
});

test("attentionMatterId links Ask and item-bound Intervention to /goals/$id while loose cards stay unlinked", () => {
  const created_at = "2026-12-14T10:00:00Z";
  assert.equal(
    attentionMatterId({
      kind: "ask",
      bot_id: "bot-1",
      bot_name: "assistant",
      ask: {
        matter: "m-ask",
        title: "发版确认",
        question: { id: "q1", author: "agent:s1", kind: "question", body: "发吗？", created_at },
      },
    }),
    "m-ask",
  );
  assert.equal(
    attentionMatterId({
      kind: "intervention",
      matter: "m-int",
      matter_title: "故障事项",
      intervention: { session: "s2", handle: "h2", created_at, question: "出错了", kind: "blocked", verdicts: ["abandon"] },
    }),
    "m-int",
  );
  assert.equal(
    attentionMatterId({
      kind: "intervention",
      intervention: { session: "s3", handle: "h3", created_at, question: "松散故障", kind: "blocked", verdicts: ["abandon"] },
    }),
    undefined,
  );
  assert.equal(
    attentionMatterId({
      kind: "suggestion",
      suggestion: {
        id: "sug-1",
        handle: "s1",
        agent: "bot-1",
        run_id: "r1",
        title: "巡检建议",
        why: "5xx",
        ask: "重启吗？",
        status: "pending",
        created_at,
      },
    }),
    undefined,
  );
});

import assert from "node:assert/strict";
import test from "node:test";
import type { ActivityResponse, MatterStatus } from "@komo/protocol";
import { attentionMatterId, displayTone, visibleTrackedItems } from "../goals/status.ts";

test("displayTone maps stale/no_wake to bad, needs_you to wait, closed/parked to off, active states to default", () => {
  const cases: Array<[MatterStatus | undefined, "wait" | "bad" | "off" | undefined]> = [
    [undefined, undefined],
    [{ display: "planned" }, undefined],
    [{ display: "in_progress" }, undefined],
    [{ display: "waiting" }, undefined],
    [{ display: "stale", no_wake: true }, "bad"],
    [{ display: "stale" }, "bad"],
    [{ display: "waiting", no_wake: true }, "bad"],
    [{ display: "needs_you" }, "wait"],
    [{ display: "parked" }, "off"],
    [{ display: "done" }, "off"],
    [{ display: "canceled" }, "off"],
    [{ display: "retired" }, "off"],
  ];
  for (const [status, expected] of cases) {
    assert.equal(displayTone(status), expected, `display=${status?.display}`);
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

test("visibleTrackedItems keeps stale/waiting/in_progress items and excludes needs_you duplicates", () => {
  const mkRow = (id: string, display: MatterStatus["display"]) => ({
    matter: {
      id,
      number: 1,
      kind: "goal" as const,
      title: id,
      state: display === "stale" || display === "waiting" ? ("waiting" as const) : ("active" as const),
      triggers: [],
      revision: 1,
      created_at: "2026-12-14T10:00:00Z",
      updated_at: "2026-12-14T10:00:00Z",
    },
    status: { display, ...(display === "stale" ? { no_wake: true } : {}) },
    attached_count: 0,
    attached_live: false,
    time: "2026-12-14T10:00:00Z",
  });
  const payload: ActivityResponse = {
    attention: [],
    tracked: {
      items: [mkRow("m-stale", "stale"), mkRow("m-wait", "waiting"), mkRow("m-needs", "needs_you")],
      workers: [],
      monitors: [],
      wakes: [],
    },
    done: { items: [], workers: [], monitors: [], cron_runs: [] },
  };
  assert.deepEqual(
    visibleTrackedItems(payload).map((r) => r.matter.id),
    ["m-stale", "m-wait"],
  );
});

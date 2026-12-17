import assert from "node:assert/strict";
import test from "node:test";
import type { Matter } from "@komo/protocol";
import { checkNote } from "./board.ts";
import { humanTime } from "./time.ts";

const matter = (id: string, fields: Partial<Matter> = {}): Matter => ({
  id, revision: 1, kind: "goal", title: id, state: "active", created_at: "2026-12-13T08:00:00Z", updated_at: "2026-12-13T08:00:00Z", ...fields,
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

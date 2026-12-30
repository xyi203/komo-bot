import assert from "node:assert/strict";
import test from "node:test";
import type { JobSummary, SessionSummary } from "@komo/protocol";
import { waitingFor } from "./waiting.ts";

const at = "2026-12-14T10:00:00Z";
const live = (s: SessionSummary) => s.state === "active" && s.current_state !== undefined;
const session = (id: string, home: string, fields: Partial<SessionSummary> = {}): SessionSummary => ({
  session: id, title: "t", state: "active", applied_seq: 0, created_at: at, updated_at: at, kind: "task", home, task: id, hidden: false, current_state: "running", ...fields,
});
const job = (handle: string, owner: string, state = "running"): JobSummary => ({
  handle, title: "CI", session: owner, state, started_at: at, command: "ci", script: false,
});

const sources = {
  jobs: [job("#73t4nc", "chat"), job("#m2", "other"), job("#m3", "chat", "ended")],
  sessions: [session("7vxdsi", "chat"), session("k2", "other"), session("k3", "chat", { current_state: undefined }), session("n1", "chat", { kind: "normal" })],
};

test("在做的事只取本会话：在跑的后台作业、没交回的后台任务", () => {
  const mine = waitingFor(sources, live, "chat");
  assert.deepEqual(mine.jobs.map((x) => x.handle), ["#73t4nc"]);
  assert.deepEqual(mine.kids.map((x) => x.session), ["7vxdsi"]);
});

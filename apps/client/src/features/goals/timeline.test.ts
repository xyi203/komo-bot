import assert from "node:assert/strict";
import test from "node:test";
import type { MatterActivity, MatterEvent, MatterNote, TaskSummary } from "@komo/protocol";
import { buildTimeline, noteBot, splitReport } from "./timeline.ts";

const task = (session: string, started: string, ended?: string): TaskSummary =>
  ({ session, handle: "w" + session, title: "worker " + session, state: ended ? "idle" : "running", source: "dispatched", started_at: started, ended_at: ended, jobs: 0 }) as TaskSummary;
const note = (id: string, kind: MatterNote["kind"], at: string, extra: Partial<MatterNote> = {}): MatterNote => ({ id, kind, author: "agent:s-main", body: id, created_at: at, ...extra });
const event = (kind: MatterEvent["kind"], at: string, to: MatterEvent["to"]): MatterEvent => ({ kind, at, to });

test("按时间排：建出在最前，同一刻先评论再换状态", () => {
  const entries = buildTimeline({
    matter: { evidence: [{ reference: { kind: "check", session: "s-main", run: "r", note: "核对过" }, provenance: "user_statement", observed_at: "2026-12-10T12:00:00Z" } as never] },
    events: [event("created", "2026-12-10T10:00:00Z", "in_progress"), event("state", "2026-12-10T12:00:00Z", "done")],
    notes: [note("n1", "note", "2026-12-10T11:00:00Z"), note("r2", "report", "2026-12-10T12:00:00Z", { session: "s-w" })],
    activity: [{ task: task("s-w", "2026-12-10T10:30:00Z", "2026-12-10T12:00:00Z") }] as MatterActivity[],
  });
  assert.deepEqual(entries.map((e) => e.key), ["e0", "ws-s-w", "n-n1", "n-r2", "c0", "e1"]);
});

test("没有 report 的交回补一条「做完了」；不是派出的会话不进时间线", () => {
  const entries = buildTimeline({
    matter: {},
    activity: [{ task: task("a", "2026-12-10T10:00:00Z", "2026-12-10T11:00:00Z") }, { task: { ...task("b", "2026-12-10T10:00:00Z"), source: "cron" } }] as MatterActivity[],
  });
  assert.deepEqual(entries.map((e) => e.key), ["ws-a", "wf-a"]);
});

test("评论作者归哪个 bot", () => {
  const bots = { "s-main": "bot-1", "s-w": "bot-2" };
  assert.equal(noteBot({ author: "agent:s-main" }, bots), "bot-1");
  assert.equal(noteBot({ author: "task:7", session: "s-w" }, bots), "bot-2");
  assert.equal(noteBot({ author: "operator" }, bots), undefined);
});

test("report 第一行是标题", () => {
  assert.deepEqual(splitReport("做完了：改图标\n换了 12 个"), { head: "做完了：改图标", rest: "换了 12 个" });
  assert.deepEqual(splitReport("只有一行"), { head: "只有一行", rest: "" });
});

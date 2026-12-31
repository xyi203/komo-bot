import type { WireEvent } from "@komo/protocol";
import assert from "node:assert/strict";
import test from "node:test";
import { mergeTail, type SessionEventsData, slimEvent, trimWindow } from "./event-window.ts";

const event = (seq: number, run?: string, extra: object = {}) => ({ seq, run_id: run, type: "message.user", data: {}, ...extra }) as unknown as WireEvent;
const window = (events: WireEvent[], rest: Partial<SessionEventsData> = {}): SessionEventsData => ({ events, next: events.at(-1)?.seq ?? 0, older: true, ...rest });
const seqs = (data: SessionEventsData) => data.events.map((e) => e.seq);

test("搭得上时保留更早的，重叠的以刚取的为准", () => {
  const fresh = event(3, "b", { type: "fresh" });
  const merged = mergeTail(window([event(1, "a"), event(2, "a"), event(3, "b")], { older: false, olderCost: 1 }), window([fresh, event(5, "b")], { olderCost: 9 }));
  assert.deepEqual(seqs(merged), [1, 2, 3, 5]);
  assert.equal(merged.events[2], fresh);
  assert.deepEqual([merged.next, merged.older, merged.olderCost], [5, false, 1]);
});

test("中间缺了一段就只用刚取的", () => {
  const tail = window([event(50), event(51)]);
  assert.equal(mergeTail(window([event(1), event(2)]), tail), tail);
  assert.equal(mergeTail(undefined, tail), tail);
});

test("裁剪不切开一轮，去掉的花费算进前面那部分", () => {
  const spent = { type: "message.assistant", data: { cost_usd: 0.5 } };
  const data = window([event(1, "a", spent), event(2, "b"), event(3, "c"), event(4, "b"), event(5, "c")], { older: false, olderCost: 1 });
  const kept = trimWindow(data, 2);
  assert.deepEqual(seqs(kept), [2, 3, 4, 5]);
  assert.deepEqual([kept.older, kept.olderCost, kept.next], [true, 1.5, 5]);
  assert.equal(trimWindow(data, 5), data);
});

test("工具输出只留子调用", () => {
  const full = event(1, "a", { type: "tool.result", data: { call_id: "x", preview: "p", body: { status: "ok", result: { calls: [1], stdout: "长" }, preview: "长" } } });
  assert.deepEqual(slimEvent(full).data, { call_id: "x", preview: "p", body: { status: "ok", result: { calls: [1] } } });
  const other = event(2);
  assert.equal(slimEvent(other), other);
});

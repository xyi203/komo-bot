import assert from "node:assert/strict";
import test from "node:test";
import { exitCode, findMonitor, monitorEnd, monitorEndTone, placeTarget, workerFallback } from "./monitor.ts";

const ended = (over: Record<string, unknown>) => ({ state: "ended", ...over }) as Parameters<typeof monitorEnd>[0];

test("a running monitor has no end", () => {
  assert.equal(monitorEnd({ state: "running" }), undefined);
});

test("the exit code comes from exit_code, or from an old Chinese detail", () => {
  assert.equal(exitCode({ exit_code: 3, detail: "已结束：脚本退出（exit=0）" }), 3);
  assert.equal(exitCode({ detail: "已结束：脚本退出（exit=0）" }), 0);
  assert.equal(exitCode({ detail: "已结束：脚本退出（exit=-1）" }), -1);
  assert.equal(exitCode({ detail: "已结束：脚本被信号终止" }), undefined);
  assert.deepEqual(monitorEnd(ended({ reason: "exit", detail: "已结束：脚本退出（exit=0）" })), { kind: "exit", code: 0 });
  assert.deepEqual(monitorEnd(ended({ reason: "exit", exit_code: 2, output: "x" })), { kind: "exit", code: 2 });
});

test("an exit without a code is a signal on new records and plain exit on old ones", () => {
  assert.deepEqual(monitorEnd(ended({ reason: "exit", output: "[监听] 被信号终止" })), { kind: "signal" });
  assert.deepEqual(monitorEnd(ended({ reason: "exit" })), { kind: "exit" });
});

test("every Gateway reason maps to a language-neutral end", () => {
  const cases: Array<[string | undefined, string]> = [
    ["timeout", "timeout"], ["stopped", "stopped"], ["cancelled", "stopped"], ["interrupted", "interrupted"],
    ["shutdown", "interrupted"], ["failed", "failed"], ["start_failed", "failed"], ["flood", "limit"], ["limit", "limit"],
    ["weird", "other"], [undefined, "other"],
  ];
  for (const [reason, kind] of cases) assert.equal(monitorEnd(ended({ reason }))?.kind, kind, String(reason));
});

test("tone: exit 0 is done, non-zero and timeouts failed, stops neutral", () => {
  assert.equal(monitorEndTone({ kind: "exit", code: 0 }), "done");
  assert.equal(monitorEndTone({ kind: "exit" }), "done");
  assert.equal(monitorEndTone({ kind: "exit", code: 1 }), "failed");
  assert.equal(monitorEndTone({ kind: "timeout" }), "failed");
  assert.equal(monitorEndTone({ kind: "stopped" }), "off");
});

test("handles match with or without # and in any case", () => {
  const list = [{ handle: "785p5c" }, { handle: "#abc" }];
  assert.equal(findMonitor(list, "#785P5C"), list[0]);
  assert.equal(findMonitor(list, "abc"), list[1]);
  assert.equal(findMonitor(list, "zzz"), undefined);
  assert.equal(findMonitor(undefined, "abc"), undefined);
});

test("the place links to a worker for task sessions and to the chat otherwise", () => {
  assert.deepEqual(placeTarget("s1", "task"), { worker: "s1" });
  assert.deepEqual(placeTarget("s1", "main"), { session: "s1" });
  assert.deepEqual(placeTarget("s1"), { session: "s1" });
});

test("a missing worker that is really a chat goes to the chat", () => {
  assert.equal(workerFallback({ kind: "main" }), "chat");
  assert.equal(workerFallback({ kind: "normal" }), "chat");
  assert.equal(workerFallback({ kind: "task" }), "gone");
  assert.equal(workerFallback(undefined), "gone");
});

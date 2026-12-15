import assert from "node:assert/strict";
import { test } from "node:test";
import type { WireEvent } from "@komo/protocol";
import { foldEvents, type Turn } from "./model.ts";
import { segments, stepsListClass, type Step } from "./process.ts";

// 照主会话里出过问题的那一轮（run 53026）拼：思考 → 调用（脚本与输出在 lean 页里被截短）→ 思考 → 调用 → 回答。
// 执行步骤面板展开第一个调用时按需取它的全文（GET /v1/sessions/{id}/events/{seq}），同组后面的思考与调用都得还在。
let seq = 0;
const ev = (type: string, data: unknown): WireEvent =>
  ({ seq: ++seq, event_id: `evt-${seq}`, run_id: "r1", at: `2026-12-15T12:00:${String(seq).padStart(2, "0")}Z`, type, data }) as unknown as WireEvent;
const reasoning = (text: string) => [{ type: "reasoning", summary: [{ type: "summary_text", text }] }];
const longCode = "await $`git log --oneline -5`;\n".repeat(40);
const longOutput = "[codemode · 完成 · 1.9s · stdout 1.8 KB]\n[bash · 完成 · 95ms]\nexit=0 stdout=1772B stderr=0B\n" + "462f5d18 网页手机端：等待中弹层窄屏改底部弹层\n".repeat(30);

function run(lean: boolean): WireEvent[] {
  seq = 0;
  return [
    ev("run.started", {}),
    ev("message.user", { text: "[后台任务 #ho3kn9] 交回" }),
    ev("message.assistant", {
      provider_blocks: reasoning("I'm verifying the main branch state."),
      tool_calls: [{ call_id: "c1", name: "codemode", arguments: { description: "核对 #m1d21j", code: lean ? longCode.slice(0, 400) : longCode } }],
      ...(lean ? { lean_cut: { "tool_calls.0.arguments.code": longCode.length } } : {}),
    }),
    ev("tool.started", { call_id: "c1" }),
    ev("tool.result", {
      call_id: "c1",
      status: "completed",
      elapsed_ms: 1947,
      preview: lean ? longOutput.slice(0, 300) : longOutput,
      ...(lean ? { lean_cut: { preview: longOutput.length } } : {}),
    }),
    ev("message.assistant", {
      provider_blocks: reasoning("The installed build matches main HEAD, so this item is verified."),
      tool_calls: [{ call_id: "c2", name: "codemode", arguments: { description: "结掉手机对话页事项", code: "await $`komo item done 1`;" } }],
    }),
    ev("tool.started", { call_id: "c2" }),
    ev("tool.result", { call_id: "c2", status: "completed", elapsed_ms: 715, preview: "[codemode · 完成 · 715ms]\nok" }),
    ev("message.assistant", { provider_blocks: [], text: "核对完了。" }),
    ev("run.completed", lean ? { lean_cut: { final_message: 9 } } : { final_message: "核对完了。" }),
  ];
}

const turnOf = (events: WireEvent[]) => foldEvents(events).items.find((item): item is Turn => item.kind === "turn")!;
const stepsOf = (turn: Turn): Step[] => segments(turn.process).flatMap((seg) => (seg.kind === "steps" ? seg.steps : []));
const shape = (steps: Step[]) => steps.map((s) => (s.kind === "think" ? `think:${s.id}` : `call:${s.id}:${s.call.status}`));

test("lean 页里一轮的步骤：思考、调用、思考、调用一个不少，截短的记下按哪条事件取全文", () => {
  const steps = stepsOf(turnOf(run(true)));
  assert.deepEqual(shape(steps), ["think:evt-3:think", "call:c1:completed", "think:evt-6:think", "call:c2:completed"]);
  const c1 = steps[1]!.kind === "call" ? steps[1]!.call : undefined;
  assert.equal(c1?.argsCut, true);
  assert.equal(c1?.previewCut, true);
  assert.equal(c1?.planEvent, "evt-3");
  assert.equal(c1?.resultEvent, "evt-5");
});

test("取全文后同轮其他步骤一个不少：把截短的两条换成完整事件，步骤的种类、顺序、id 与思考原文都不变", () => {
  const lean = run(true);
  const full = run(false);
  // 只替换按需取回的那两条（派出调用的 message.assistant 与它的 tool.result），其余仍是 lean 页里的
  const mixed = lean.map((e) => (e.event_id === "evt-3" || e.event_id === "evt-5" ? full.find((f) => f.event_id === e.event_id)! : e));
  const before = stepsOf(turnOf(lean));
  const after = stepsOf(turnOf(mixed));
  assert.deepEqual(shape(after), shape(before));
  assert.equal(new Set(after.map((s) => s.id)).size, after.length, "步骤 id 不能撞（React key）");
  const thinks = after.filter((s): s is Extract<Step, { kind: "think" }> => s.kind === "think").map((s) => s.text);
  assert.deepEqual(thinks, ["I'm verifying the main branch state.", "The installed build matches main HEAD, so this item is verified."]);
  const c1 = after[1]!.kind === "call" ? after[1]!.call : undefined;
  assert.equal(c1?.preview, full[4]!.data && (full[4]!.data as { preview: string }).preview);
});

test("执行步骤面板里的组不限高、不自己滚（面板整块滚），对话里的组照旧限高", () => {
  const panel = stepsListClass(false);
  assert.doesNotMatch(panel, /max-h-|overflow-(auto|hidden|scroll)/);
  assert.match(stepsListClass(true), /max-h-\[min\(400px,50vh\)\]/);
  assert.match(stepsListClass(true), /overflow-auto/);
});

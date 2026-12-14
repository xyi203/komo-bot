import assert from "node:assert/strict";
import test from "node:test";
import type { SessionTree, TreeEntry } from "@komo/api";
import type { View } from "@/features/conversation/model";
import { contextParts, contextView } from "./context-usage.ts";

function tree(...rows: Partial<TreeEntry>[]): SessionTree {
  return {
    entries: rows.map((row, i) => ({
      type: "message", timestamp: "", id: String(i + 1), parentId: i ? String(i) : null, ...row,
    })),
    leafId: String(rows.length),
  };
}

const before = { usage: 106000 } as View;
const assistant = { role: "assistant", content: "keep", usage: { input: 106000 } };
const decision = { context_tokens: 106000, post_compaction_tokens: 22800 };
const compact = { type: "compaction", firstKeptEntryId: "2", summary: "memo", details: { reason: "idle", decision } };
const history = [{ message: { role: "user", content: "x".repeat(400) } }, { message: assistant }, compact];
const event = { type: "context.compacted", data: { outcome: "compacted", decision } };

test("空闲压缩只计保留段和摘要，保留段的实报用量不会覆盖压缩后的估算", () => {
  const data = tree(...history);
  const parts = contextParts(data)!;
  assert.equal(parts.est.summary, 1);
  assert.equal(parts.est.messages, 1);
  const view = contextView(before, data, undefined);
  assert.deepEqual(view.idle, { before: 106000, after: 22800 });
  assert.equal(view.measured, false);
  assert.equal(view.total, 22800);
});

test("压缩后的新请求恢复实报，只有未报告用量的回复时仍显示估算", () => {
  const noUsage = { message: { role: "assistant", content: "new" } };
  assert.equal(contextView(before, tree(...history, noUsage), undefined).measured, false);
  const message = { ...assistant, usage: { input: 23000 } };
  const view = contextView(before, tree(...history, { message }), undefined);
  assert.equal(view.measured, true);
  assert.equal(view.total, 23000);
  assert.equal(view.idle?.before, 106000);
});

test("重置清空上次压缩与数字，保留交接消息，不带入旧系统段", () => {
  const data = tree(
    ...history,
    { type: "custom", customType: "komo.system", data: { model: [{ sections: { memory: "old memory" } }] } },
    { type: "compaction", firstKeptEntryId: "5", summary: "" },
    { type: "context_edit", targetId: "5", replacement: null },
    { message: { role: "user", content: "next" } },
  );
  const view = contextView(before, data, undefined);
  assert.equal(view.idle, undefined);
  assert.equal(view.measured, false);
  assert.deepEqual(view.rows, [{ key: "messages", tokens: 1 }]);
});

test("旧自定义条目的外层 head 与内层摘要生效，其他分支的压缩不参与", () => {
  const data = tree(
    ...history.slice(0, 2),
    { type: "custom", customType: "komo.compaction", data: { head: 2, data: { text: "12345678" } } },
    compact,
    { type: "context_edit", targetId: "2", parentId: "3" },
  );
  const view = contextView(before, data, undefined);
  assert.equal(view.idle, undefined);
  assert.deepEqual(view.rows, [{ key: "summary", tokens: 2 }]);
  assert.equal(view.measured, false);
});

test("不加载树时按事件顺序更新用量，跳过衰减与未执行的压缩", () => {
  const report = { type: "message.assistant", data: { input_tokens: 106000 } };
  for (const outcome of ["skipped", "decayed"]) {
    assert.equal(contextView(before, undefined, undefined, [report, { ...event, data: { outcome } }]).total, 106000);
  }
  const estimated = contextView(before, undefined, undefined, [report, event]);
  assert.equal(estimated.measured, false);
  assert.equal(estimated.total, 22800);
  const reset = contextView(before, tree(...history), undefined, [event, { type: "conversation.boundary", data: {} }]);
  assert.equal(reset.total, 0);
  assert.equal(reset.idle, undefined);
  const measured = contextView({ usage: 23000 } as View, tree(...history), undefined, [event, { ...report, data: { input_tokens: 23000 } }]);
  assert.equal(measured.total, 23000);
  assert.equal(measured.measured, true);
});

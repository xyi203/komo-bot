import assert from "node:assert/strict";
import test from "node:test";
import { quoteLine, splitQuote, withQuote } from "./quote.ts";

test("引用拼在话前面，再拆得回来", () => {
  const sent = withQuote(quoteLine("**已经建好了**：\n- 每天 9:00"), "改成 10 点\n\n谢谢");
  assert.equal(sent, "> 已经建好了： 每天 9:00\n\n改成 10 点\n\n谢谢");
  assert.deepEqual(splitQuote(sent), { quote: "已经建好了： 每天 9:00", text: "改成 10 点\n\n谢谢" });
});

test("没有引用、只有引用没有话的原样返回；长的截到 200 字", () => {
  assert.deepEqual(splitQuote("在吗"), { text: "在吗" });
  assert.deepEqual(splitQuote("> 只有这一行"), { text: "> 只有这一行" });
  assert.equal([...quoteLine("长".repeat(300))].length, 201);
});

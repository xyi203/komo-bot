import assert from "node:assert/strict";
import { test } from "node:test";
import type { WireEvent } from "@komo/protocol";
import { answeredQuestion, cardAnswer, cutAt, fullArguments, wakeHeaderOf } from "./events.ts";

const ev = (type: string, data: unknown) => ({ seq: 1, event_id: "evt-1", run_id: "r1", at: "2026-12-15T00:00:00Z", type, data }) as unknown as WireEvent;

test("cutAt 认字段本身和它底下的路径", () => {
  const e = ev("message.assistant", { lean_cut: { "tool_calls.1.arguments.code": 900, "provider_blocks.0.thinking": 700 } });
  assert.equal(cutAt(e, "tool_calls.1.arguments"), true);
  assert.equal(cutAt(e, "tool_calls.0.arguments"), false);
  assert.equal(cutAt(e, "tool_calls.1"), true);
  assert.equal(cutAt(e, "provider_blocks"), true);
  // 前缀要在路径边界上：tool_calls.1 不该算到 tool_calls.10
  assert.equal(cutAt(ev("message.assistant", { lean_cut: { "tool_calls.10.arguments.code": 1 } }), "tool_calls.1"), false);
});

test("没有 lean_cut（老 Gateway 或没截）就是没截", () => {
  assert.equal(cutAt(ev("tool.result", { preview: "短" }), "preview"), false);
  assert.equal(cutAt(ev("tool.result", undefined), "preview"), false);
});

test("fullArguments 按 call_id 找完整参数", () => {
  const e = ev("message.assistant", { tool_calls: [{ call_id: "a", name: "bash", arguments: { command: "ls" } }, { call_id: "b", name: "codemode", arguments: { code: "全文" } }] });
  assert.deepEqual(fullArguments(e, "b"), { code: "全文" });
  assert.equal(fullArguments(e, "x"), undefined);
  assert.equal(fullArguments(undefined, "b"), undefined);
});

test("系统交回的结果认得出来，不当成用户说的话", () => {
  assert.equal(wakeHeaderOf("[后台脚本 #cidt0v「跑全量测试」结束] 转后台后又跑了 2 分 26 秒\n\nfmt exit=0"), "[后台脚本 #cidt0v「跑全量测试」结束] 转后台后又跑了 2 分 26 秒");
  assert.equal(wakeHeaderOf("[后台脚本 #cidt0v「跑全量测试」中断] 转后台后又跑了 3 秒"), "[后台脚本 #cidt0v「跑全量测试」中断] 转后台后又跑了 3 秒");
  assert.equal(wakeHeaderOf("[后台命令 #a1b2c3「make」结束] 退出码 4，用时 5 秒\n\n输出末尾：\nboom"), "[后台命令 #a1b2c3「make」结束] 退出码 4，用时 5 秒");
  assert.equal(wakeHeaderOf("后台脚本跑完了吗"), null);
});

test("确认卡片与提问的答复都认得出问题和答案", () => {
  for (const id of ["#q12", "#c12"]) {
    assert.deepEqual(answeredQuestion(`[唤醒 · 用户答复 确认 ${id}] 问：推送代码\n答：允许这次`), { question: "推送代码", answer: "允许这次" });
  }
  assert.equal(answeredQuestion("[唤醒 · 用户答复 确认 #x12] 问：a\n答：b"), undefined);
});

test("点掉的卡片只留做什么和点了哪个，不带命令；对提问的答复不算", () => {
  const said = (id: string, question: string, answer: string) => cardAnswer(`[唤醒 · 用户答复 确认 ${id}] 问：${question}\n答：${answer}`);
  assert.deepEqual(said("#c1", "安装或更新程序：echo a；ls：b", "允许这次"), { title: "安装或更新程序", answer: "允许这次", declined: false });
  assert.deepEqual(said("#c2", "推送代码：git push", "不允许"), { title: "推送代码", answer: "不允许", declined: true });
  assert.deepEqual(said("#c3", "连接 Gmail", "先不连"), { title: "连接 Gmail", answer: "先不连", declined: true });
  assert.equal(said("#q1", "推送代码：现在推吗", "推"), undefined);
});

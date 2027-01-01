import assert from "node:assert/strict";
import { test } from "node:test";
import type { NestedCallView } from "@komo/protocol";
import { callDetail, categoryOf } from "./process.ts";

test("外部 agent 的一轮写它在做哪一步，不把说给它的话当标题", () => {
  const call = { name: "agent_turn", args: { agent: "agy", model: "gemini-4", system: "很长的系统提示", prompt: "说给它的话" } };
  assert.equal(categoryOf(call), "agent");
  assert.equal(callDetail(call), "agy/gemini-4");
  assert.equal(callDetail({ ...call, args: { agent: "agy", model: "" } }), "agy");
  const nested = ["读 a.rs", "跑测试"].map((tool, i) => ({ id: `s${i + 1}`, tool, args: null, state: "started" }) as NestedCallView);
  assert.equal(callDetail({ ...call, nested }), "跑测试");
});

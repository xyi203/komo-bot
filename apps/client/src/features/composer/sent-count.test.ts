import assert from "node:assert/strict";
import test from "node:test";
import type { WireEvent } from "@komo/protocol";
import { countSent } from "./sent-count.ts";

const said = (text: string) => ({ type: "message.user", data: { text } }) as unknown as WireEvent;
const woke = (answer: string) => said(`[唤醒 · 用户答复 i-3「发布观察」 #q1] 问：要不要回滚？\n答：${answer}`);

test("普通消息按原话数", () => {
  assert.equal(countSent([said("好"), said("好 "), said("不好")], "好"), 2);
  assert.equal(countSent(undefined, "好"), 0);
});

test("答提问的话按唤醒正文里的答复数", () => {
  assert.equal(countSent([woke("先观察\n半小时")], " 先观察\n半小时 "), 1);
  assert.equal(countSent([woke("先观察")], "要不要回滚？"), 0);
});

test("答的正好是推荐项时去掉后缀再比", () => {
  assert.equal(countSent([woke("先观察（推荐项）")], "先观察"), 1);
});

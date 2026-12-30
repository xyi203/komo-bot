import assert from "node:assert/strict";
import test from "node:test";
import type { WireEvent } from "@komo/protocol";
import { answeredQuestion } from "./events.ts";
import { foldEvents } from "./model.ts";
import { chatItems } from "./receipts.ts";

const response = "[唤醒 · 用户答复 019a1「发布范围」 #q1] 问：范围？\n答：仅网页端（推荐项）";
const report = "[后台任务 #abc12「核对登录」已完成 · 1 轮工具调用 · 2 秒]\n\n核对完成\n\n（这是后台任务交回的结果，不是用户发来的消息；用户看不到上面这段，请把结论转告用户。）";

function turn(run_id: string, text: string, answer: string) {
  return [
    { type: "run.started" },
    { type: "message.user", data: { text } },
    { type: "message.assistant", data: { text: answer } },
    { type: "run.completed" },
  ].map((event) => ({ ...event, run_id }) as WireEvent);
}

test("已答复卡从事件重建，保留多行文字并去掉推荐提示", () => {
  assert.deepEqual(answeredQuestion(response), { question: "范围？", answer: "仅网页端" });
  assert.equal(answeredQuestion(response.replace("仅网页端（推荐项）", "甲\n乙"))?.answer, "甲\n乙");
  assert.equal(answeredQuestion("[唤醒 · 其他来源]"), undefined);
});

test("交回那轮不画交回的原文，bot 的回答照常是气泡，原始轮次不动", () => {
  const view = foldEvents([...turn("1", "核对", "已派出"), ...turn("2", report, "核对完成")]);
  assert.partialDeepStrictEqual(chatItems(view)[1], { users: [], answer: { text: "核对完成" } });
  assert.equal(view.turns.get("2")?.users[0].text, report);
});

test("紧接着的答复轮原样重复交回的回答时不再画一遍，不同的回答照画", () => {
  const same = foldEvents([...turn("2", report, "核对完成"), ...turn("3", response, "核对完成")]);
  assert.partialDeepStrictEqual(chatItems(same)[1], { users: [{ text: response }], answer: null });
  const different = foldEvents([...turn("2", report, "核对完成"), ...turn("3", response, "已调整范围")]);
  assert.partialDeepStrictEqual(chatItems(different)[1], { answer: { text: "已调整范围" } });
  const apart = foldEvents([...turn("2", report, "核对完成"), ...turn("3", "好", "嗯"), ...turn("4", response, "核对完成")]);
  assert.partialDeepStrictEqual(chatItems(apart)[2], { answer: { text: "核对完成" } });
});

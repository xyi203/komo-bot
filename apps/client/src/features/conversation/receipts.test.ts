import assert from "node:assert/strict";
import test from "node:test";
import type { RunReceipt, WireEvent } from "@komo/protocol";
import { answeredQuestion } from "./events";
import { foldEvents } from "./model";
import { chatItems } from "./receipts";

const response = "[唤醒 · 用户答复 019a1「发布范围」 #q1] 问：范围？\n答：仅网页端（推荐项）";
const report = "[后台任务 #abc12「核对登录」已完成 · 1 轮工具调用 · 2 秒]\n\n核对完成\n\n（这是后台任务交回的结果，不是用户发来的消息；用户看不到上面这段，请把结论转告用户。）";
const receipt = { kind: "worker", run: "1", target: "abc12", task: { handle: "abc12" } } as RunReceipt;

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

test("只合并匹配的交回，保留执行记录、后续答复和不同的回复", () => {
  const events = [...turn("1", "核对", "已派出"), ...turn("2", report, "核对完成")];
  const view = foldEvents([...events, ...turn("3", response, "核对完成")]);
  const { byRun, items } = chatItems(view, [receipt]);
  assert.equal(byRun.get("1")?.[0].result, "核对完成");
  assert.equal(view.turns.get("2")?.users[0].text, report);
  assert.equal(items.filter((x) => x.kind === "turn" && x.answer).length, 1);
  assert.partialDeepStrictEqual(items.at(-1), { users: [{ text: response }] });
  const different = foldEvents([...events, ...turn("3", response, "已调整范围")]);
  assert.partialDeepStrictEqual(chatItems(different, [receipt]).items.at(-1), { answer: { text: "已调整范围" } });
  assert.partialDeepStrictEqual(chatItems(foldEvents(turn("2", report, "核对完成")), [receipt]).items[0], { answer: { text: "核对完成" } });
});

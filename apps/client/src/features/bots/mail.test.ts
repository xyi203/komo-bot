import assert from "node:assert/strict";
import test from "node:test";
import { botMailOf } from "./mail.ts";

test("bot 发来的消息去掉给模型看的答复提示，新旧写法都认", () => {
  const head = "[唤醒 · 来自 bot 小红 的提问 m12，不是用户说的]\n今天发布吗？";
  for (const hint of [
    '（答复：tools.task({ action: "message", reply: "m12", text })。这一轮只能答复，不能再向别的 bot 提问或交办。）',
    '（做完用 tools.task({ action: "message", reply: "m12", text }) 回一句结果。）',
    "（答复：komo bot reply m12 < 正文。）",
  ]) {
    assert.equal(botMailOf(`${head}\n\n${hint}`)?.body, "今天发布吗？");
  }
});

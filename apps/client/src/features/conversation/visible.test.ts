import assert from "node:assert/strict";
import test from "node:test";
import type { Item, Turn } from "./model.ts";
import { hasSomethingToShow, isForBotOnly } from "./visible.ts";

const isPrompt = (text: string) => text.startsWith("[唤醒");
const at = "2026-12-26T09:00:00Z";
const turn = (user: string, answer: string, rest: Partial<Turn> = {}): Turn => ({
  kind: "turn", id: "r", run: "r", users: [{ id: "u", text: user, at }], process: [{ kind: "think", id: "t", text: "想一下" }],
  answer: answer ? { id: "a", text: answer, at } : null, start: at, end: at, status: "done", ...rest,
});

test("被叫醒又没什么要说的一轮不出现", () => {
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "NO_REPLY"), isPrompt), false);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", ""), isPrompt), false);
});

test("有话、用户说过话、没做成都要出现", () => {
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "报警清零了"), isPrompt), true);
  assert.equal(hasSomethingToShow(turn("看一眼报警", "NO_REPLY"), isPrompt), true);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "", { status: "failed", reason: "额度用完" }), isPrompt), true);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "", { status: "running" }), isPrompt), true);
});

const reply = (fields: Record<string, unknown> = {}) => ({ kind: "reply", id: "r", text: "x", at, ...fields }) as unknown as Item;
const receipt = (type: string) => ({ type, bot: "a", documents: [] });
const tidy = { builtin: "tidy_up", name: "整理记忆" };

test("改身份说明和整理记忆的记录、整理记忆提的卡只留给 bot 看", () => {
  assert.equal(isForBotOnly(reply({ reply: "receipt", receipt: receipt("soul") })), true);
  assert.equal(isForBotOnly(reply({ reply: "receipt", receipt: receipt("tidy_up"), from: tidy })), true);
  assert.equal(isForBotOnly(reply({ reply: "card", from: tidy })), true);
  assert.equal(isForBotOnly(reply({ reply: "receipt", from: tidy })), true);
});

test("整理记忆被停掉的那句、别的来源的卡、定时结果和普通的话照画", () => {
  assert.equal(isForBotOnly(reply({ from: tidy })), false);
  assert.equal(isForBotOnly(reply({ reply: "card", from: { builtin: "look_around", name: "主动看看" } })), false);
  assert.equal(isForBotOnly(reply({ reply: "routine_result", from: { name: "开热水器" } })), false);
  assert.equal(isForBotOnly(reply()), false);
});

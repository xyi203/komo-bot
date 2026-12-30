import assert from "node:assert/strict";
import test from "node:test";
import type { Item, Turn } from "./model.ts";
import { hasSomethingToShow, isOwnerEdit } from "./visible.ts";

const isPrompt = (text: string) => text.startsWith("[唤醒");
const at = "2026-12-26T09:00:00Z";
const turn = (user: string, answer: string, rest: Partial<Turn> = {}): Turn => ({
  kind: "turn", id: "r", run: "r", users: [{ text: user, at }], process: [{ kind: "think", id: "t", text: "想一下" }],
  answer: answer ? { id: "a", text: answer, at } : null, start: at, end: at, status: "done", recall: [], ...rest,
});

test("被叫醒又没什么要说的一轮不出现", () => {
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "NO_REPLY"), false, isPrompt), false);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", ""), false, isPrompt), false);
});

test("有话、有卡片、用户说过话、没做成都要出现", () => {
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "报警清零了"), false, isPrompt), true);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "NO_REPLY"), true, isPrompt), true);
  assert.equal(hasSomethingToShow(turn("看一眼报警", "NO_REPLY"), false, isPrompt), true);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "", { status: "failed", reason: "额度用完" }), false, isPrompt), true);
  assert.equal(hasSomethingToShow(turn("[唤醒 · 定时]", "", { status: "running" }), false, isPrompt), true);
});

test("用户自己改身份说明的记录不画，整理记忆的回执和普通的话照画", () => {
  const reply = (type?: string) => ({ kind: "reply", id: "r", text: "x", at, receipt: type && { type, bot: "a", documents: [] } }) as unknown as Item;
  assert.equal(isOwnerEdit(reply("soul")), true);
  assert.equal(isOwnerEdit(reply("tidy_up")), false);
  assert.equal(isOwnerEdit(reply()), false);
});

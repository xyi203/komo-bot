import assert from "node:assert/strict";
import test from "node:test";
import type { ChatRow } from "@komo/protocol";
import { readLastChats, rememberChat, resumeChat } from "./last-chat.ts";

const chat = (id: string, bot: string, main = false) => ({ id, bot, main }) as ChatRow;
const chats = [chat("main-a", "a", true), chat("s1", "a"), chat("s2", "b")];

test("切回一个 bot 回到它上次开着的支线", () => {
  assert.equal(resumeChat("a", { a: "s1" }, chats, "/bots/b"), "s1");
  assert.equal(resumeChat("a", { a: "s1" }, chats, "/automations"), "s1");
});

test("没记过、已经不在、归了别的 bot、清单没取到，都回主对话", () => {
  assert.equal(resumeChat("a", {}, chats, "/bots/b"), null);
  assert.equal(resumeChat("a", { a: "gone" }, chats, "/bots/b"), null);
  assert.equal(resumeChat("a", { a: "s2" }, chats, "/bots/b"), null);
  assert.equal(resumeChat("a", { a: "main-a" }, chats, "/bots/b"), null);
  assert.equal(resumeChat("a", { a: "s1" }, undefined, "/bots/b"), null);
});

test("正开着那段支线时再点 bot 去主对话", () => {
  assert.equal(resumeChat("a", { a: "s1" }, chats, "/sessions/s1"), null);
});

test("各个 bot 分开记，回到主对话就清掉自己那条", () => {
  const store = new Map<string, string>();
  const localStorage = { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => void store.set(key, value) };
  Object.assign(globalThis, { window: { localStorage } });
  rememberChat("a", "s1");
  rememberChat("b", "s2");
  assert.deepEqual(readLastChats(), { a: "s1", b: "s2" });
  rememberChat("a");
  assert.deepEqual(readLastChats(), { b: "s2" });
  store.set("komo.bots.lastChat", "[1]");
  assert.deepEqual(readLastChats(), {});
});

import assert from "node:assert/strict";
import test from "node:test";
import { isBotNamed, withDisplayName } from "./bot-name.ts";

test("默认 bot 没起过名字显示 Komo Bot，起过的和别的 bot 不动", () => {
  assert.equal(withDisplayName({ name: "assistant", default: true }).name, "Komo Bot");
  assert.equal(withDisplayName({ name: "Komo", default: true }).name, "Komo Bot");
  assert.equal(withDisplayName({ name: "小管家", default: true }).name, "小管家");
  assert.equal(withDisplayName({ name: "assistant", default: false }).name, "assistant");
});

test("消息里的原名认得出是默认 bot", () => {
  assert.equal(isBotNamed({ name: "Komo Bot", default: true }, "assistant"), true);
  assert.equal(isBotNamed({ name: "Nit", default: false }, "assistant"), false);
});

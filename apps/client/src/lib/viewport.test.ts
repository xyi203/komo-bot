import assert from "node:assert/strict";
import test from "node:test";
import { KEYBOARD_MIN, keyboardOpen, nextBaseline } from "./viewport.ts";

test("iOS：innerHeight 不随键盘变，直接当基准", () => {
  const b = nextBaseline(null, { width: 402, height: 500, innerHeight: 874 });
  assert.equal(b.height, 874);
  assert.equal(keyboardOpen(b.height, 500, true), true);
});

test("Android resizes-content：innerHeight 跟着缩，靠见过的最大值", () => {
  let b = nextBaseline(null, { width: 412, height: 860, innerHeight: 860 });
  b = nextBaseline(b, { width: 412, height: 520, innerHeight: 520 });
  assert.equal(b.height, 860);
  assert.equal(keyboardOpen(b.height, 520, true), true);
});

test("地址栏伸缩这种小变化不算键盘", () => {
  assert.equal(keyboardOpen(874, 874 - 60, true), false);
  assert.equal(keyboardOpen(874, 874 - KEYBOARD_MIN, true), true);
});

test("焦点不在输入框里不算键盘（外接键盘、缩放）", () => {
  assert.equal(keyboardOpen(874, 400, false), false);
});

test("转屏后基准重来", () => {
  const portrait = nextBaseline(null, { width: 402, height: 874, innerHeight: 874 });
  const landscape = nextBaseline(portrait, { width: 874, height: 402, innerHeight: 402 });
  assert.deepEqual(landscape, { width: 874, height: 402 });
});

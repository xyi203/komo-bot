import assert from "node:assert/strict";
import test from "node:test";
import { swipeOf } from "./swipe.ts";

test("横着划够远才开合抽屉，上下滚动不会误触", () => {
  assert.equal(swipeOf(90, 10), "right");
  assert.equal(swipeOf(-90, 10), "left");
  assert.equal(swipeOf(40, 0), null);
  assert.equal(swipeOf(80, 70), null);
});

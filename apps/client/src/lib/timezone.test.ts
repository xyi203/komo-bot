import assert from "node:assert/strict";
import test from "node:test";
import { sameClock } from "./timezone.ts";

test("同一个钟的两个名字算一样，偏移不同或只有夏令时不同算不一样", () => {
  assert.equal(sameClock("Asia/Shanghai", "Asia/Singapore"), true);
  assert.equal(sameClock("UTC", "Asia/Shanghai"), false);
  assert.equal(sameClock("Europe/London", "UTC"), false);
});

test("认不出的时区不当成不一样", () => {
  assert.equal(sameClock("Nowhere/Land", "Asia/Shanghai"), true);
});

import assert from "node:assert/strict";
import test from "node:test";
import { shortAgo } from "./time.ts";

const now = Date.parse("2026-12-14T12:00:00Z");
const ago = (ms: number) => shortAgo(new Date(now - ms).toISOString(), now);

test("行尾相对时间按分钟、小时、天，30 天外写日期", () => {
  assert.deepEqual(ago(20_000), { unit: "now" });
  assert.deepEqual(ago(5 * 60_000), { unit: "min", n: 5 });
  assert.deepEqual(ago(3 * 3_600_000 + 1), { unit: "hour", n: 3 });
  assert.deepEqual(ago(3 * 86_400_000), { unit: "day", n: 3 });
  assert.deepEqual(ago(40 * 86_400_000), { unit: "date" });
  assert.equal(shortAgo("坏的", now), null);
});

import assert from "node:assert/strict";
import test from "node:test";
import type { Item, Turn } from "./model.ts";
import { timeDividers } from "./time-gap.ts";

const turn = (id: string, start: string, end: string, rest: Partial<Turn> = {}): Turn => ({
  kind: "turn", id, run: id, users: [{ id: `${id}-u`, text: "hi", at: start }], process: [], answer: { id: `${id}-a`, text: "ok", at: end }, start, end, status: "done", ...rest,
});
const at = (clock: string) => `2026-12-26T${clock}:00Z`;

test("第一条和隔了一阵的写时间，紧接着说的不写", () => {
  const items: Item[] = [turn("a", at("09:00"), at("09:20")), turn("b", at("09:30"), at("09:31")), turn("c", at("11:00"), at("11:01"))];
  assert.deepEqual([...timeDividers(items)], [["a", at("09:00")], ["c", at("11:00")]]);
});

test("不画出来的一轮不占时间", () => {
  const items: Item[] = [turn("a", at("09:00"), at("09:01")), turn("gone", at("10:00"), at("10:01"), { users: [], answer: null }), turn("b", at("10:02"), at("10:03"))];
  assert.deepEqual([...timeDividers(items).keys()], ["a", "b"]);
});

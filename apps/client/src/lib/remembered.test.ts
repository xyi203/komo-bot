import assert from "node:assert/strict";
import { test } from "node:test";
import { parseRemembered, readRemembered, writeRemembered } from "./remembered.ts";

function memoryStore() {
  const map = new Map<string, string>();
  return { map, getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) };
}

test("不同的 localStorage 键互不相干", () => {
  const store = memoryStore();
  writeRemembered("komo.a", "x", true, store);
  writeRemembered("komo.b", "x", false, store);
  assert.equal(readRemembered("komo.a", "x", store), true);
  assert.equal(readRemembered("komo.b", "x", store), false);
  assert.equal(readRemembered("komo.a", "y", store), undefined);
});

test("LRU：超过上限丢最久没点过的，重新点过的挪到最后", () => {
  const store = memoryStore();
  for (const id of ["a", "b", "c"]) writeRemembered("k", id, true, store, 3);
  writeRemembered("k", "a", false, store, 3);
  writeRemembered("k", "d", true, store, 3);
  assert.deepEqual(Object.keys(parseRemembered(store.map.get("k") ?? null)), ["c", "a", "d"]);
});

test("存坏了、读写抛错都当没记过", () => {
  assert.deepEqual(parseRemembered("not json"), {});
  assert.deepEqual(parseRemembered("[1]"), {});
  assert.deepEqual(parseRemembered(JSON.stringify({ a: true, b: "x" })), { a: true });
  const broken = { getItem: (): string | null => { throw new Error("denied"); }, setItem: () => { throw new Error("quota"); } };
  assert.equal(readRemembered("k", "a", broken), undefined);
  assert.doesNotThrow(() => writeRemembered("k", "a", true, broken));
  assert.equal(readRemembered("k", "a", undefined), undefined);
});

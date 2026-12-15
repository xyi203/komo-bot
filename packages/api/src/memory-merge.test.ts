import assert from "node:assert/strict";
import { test } from "node:test";
import type { MemoryChangesResponse } from "@komo/protocol";
import { mergeMemoryChanges } from "./memory-merge.ts";

const runs = (...names: string[]): MemoryChangesResponse => ({ runs: names.map((run) => ({ run, documents: [] })) });
const names = (r: MemoryChangesResponse) => r.runs.map((x) => x.run);

test("新取到的一轮并进来，别的轮不动", () => {
  assert.deepEqual(names(mergeMemoryChanges(runs("a", "b"), runs("c"), ["c"])), ["a", "b", "c"]);
});

test("问过的轮整份换成新的，不重复", () => {
  const previous: MemoryChangesResponse = { runs: [{ run: "a", documents: [] }, { run: "b", documents: [] }] };
  const fresh: MemoryChangesResponse = { runs: [{ run: "b", documents: [{ doc: "memory" } as never] }] };
  const merged = mergeMemoryChanges(previous, fresh, ["b"]);
  assert.deepEqual(names(merged), ["a", "b"]);
  assert.equal(merged.runs[1]!.documents.length, 1);
});

test("老 Gateway 不认 runs、回了整个会话：结果与只回问的那轮一样", () => {
  assert.deepEqual(names(mergeMemoryChanges(runs("a"), runs("a", "b"), ["b"])), ["a", "b"]);
});

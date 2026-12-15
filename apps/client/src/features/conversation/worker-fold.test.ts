import assert from "node:assert/strict";
import { test } from "node:test";
import { parseRemembered } from "../../lib/remembered.ts";
import { WORKER_CARDS_KEY, readWorkerCollapsed, workerCardId, writeWorkerCollapsed } from "./worker-fold.ts";

function memoryStore() {
  const map = new Map<string, string>();
  return { map, getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) };
}

const S = "01a175a3-6ca3-7560-a92d-ae9b312edf8d";

test("键：会话 id + worker 短号，不同会话同一个短号互不相干", () => {
  assert.equal(workerCardId(S, "jdpdql"), S + "|jdpdql");
  assert.notEqual(workerCardId("a", "x"), workerCardId("b", "x"));
});

test("没点过的卡片：没有记录，组件用默认（展开）", () => {
  assert.equal(readWorkerCollapsed(S, "jdpdql", memoryStore()), undefined);
});

test("收起 → 刷新（重新读）→ 仍收起；展开 → 刷新 → 仍展开", () => {
  const store = memoryStore();
  writeWorkerCollapsed(S, "jdpdql", true, store);
  assert.equal(readWorkerCollapsed(S, "jdpdql", store), true);
  writeWorkerCollapsed(S, "jdpdql", false, store);
  assert.equal(readWorkerCollapsed(S, "jdpdql", store), false);
  assert.deepEqual(parseRemembered(store.map.get(WORKER_CARDS_KEY) ?? null), { [S + "|jdpdql"]: false });
});

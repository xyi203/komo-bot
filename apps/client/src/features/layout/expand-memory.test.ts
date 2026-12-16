import assert from "node:assert/strict";
import { test } from "node:test";
import { EXPANDED_KEY, expandId, followRoute, initialExpand, parseExpanded, readExpanded, writeExpanded, type ExpandState } from "./expand-memory.ts";

function memoryStore() {
  const map = new Map<string, string>();
  return { map, getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) };
}

const BOT = "01a2494e-f59d-773e-ae89-746c4de75451";

test("键按 bot id 分：bot 行、已完成的后台任务、已归档各一条", () => {
  assert.equal(expandId("bot", BOT), "bot:" + BOT);
  assert.notEqual(expandId("bot", BOT), expandId("finished", BOT));
  assert.notEqual(expandId("archived", "a"), expandId("archived", "b"));
});

test("读写：点了展开 / 收起，刷新（重新读）后照旧；没记过是 undefined", () => {
  const store = memoryStore();
  const id = expandId("bot", BOT);
  assert.equal(readExpanded(id, store), undefined);
  writeExpanded(id, true, store);
  assert.equal(readExpanded(id, store), true);
  writeExpanded(expandId("finished", BOT), true, store);
  writeExpanded(id, false, store);
  assert.equal(readExpanded(id, store), false);
  assert.equal(readExpanded(expandId("finished", BOT), store), true);
  assert.deepEqual(Object.keys(parseExpanded(store.map.get(EXPANDED_KEY) ?? null)), [expandId("finished", BOT), id]);
});

test("刷新后：记过的优先；没记过用默认；路由落在它下面至少展开", () => {
  assert.deepEqual(initialExpand(true, false, null), { open: true, inside: null });
  assert.deepEqual(initialExpand(undefined, false, null), { open: false, inside: null });
  assert.deepEqual(initialExpand(false, false, "/sessions/w1"), { open: true, inside: "/sessions/w1" });
});

test("路由变化不会让它收起：展开着点 worker 行、点主对话、切到别的页面，一直展开", () => {
  let s: ExpandState = { open: true, inside: "/bots/" + BOT };
  for (const inside of ["/sessions/worker-1", "/bots/" + BOT, null, "/sessions/side-chat", null]) {
    s = followRoute(s, inside);
    assert.equal(s.open, true, String(inside));
  }
});

test("在主对话（点 bot 行）时 bot 自动展开，切走不会自动收起", () => {
  let s = initialExpand(false, false, "/bots/" + BOT);
  assert.equal(s.open, true);
  s = followRoute(s, null); // 去了别的 bot 或页面
  assert.equal(s.open, true);
  // 用户自己收起后再点 bot 行（回到主对话，新的一页）会再展开
  s = followRoute({ ...s, open: false }, "/bots/" + BOT);
  assert.equal(s.open, true);
});

test("用户收起的：离开这个 bot 的路由不会自己展开，也不会被改；换到它下面的新一页才自动展开", () => {
  let s: ExpandState = { open: false, inside: null };
  s = followRoute(s, null);
  assert.equal(s.open, false);
  s = followRoute(s, "/sessions/worker-1");
  assert.equal(s.open, true);
});

test("LRU：超过上限丢最久没点过的", () => {
  const store = memoryStore();
  for (let i = 0; i < 8; i++) writeExpanded(expandId("bot", "b" + i), true, store, 3);
  writeExpanded(expandId("bot", "b5"), false, store, 3);
  assert.deepEqual(Object.keys(parseExpanded(store.map.get(EXPANDED_KEY) ?? null)), ["bot:b6", "bot:b7", "bot:b5"]);
});

test("存坏了、读写抛错都当没记过", () => {
  assert.deepEqual(parseExpanded("not json"), {});
  assert.deepEqual(parseExpanded("[1,2]"), {});
  assert.deepEqual(parseExpanded(JSON.stringify({ a: true, b: "x" })), { a: true });
  const broken = { getItem: (): string | null => { throw new Error("denied"); }, setItem: () => { throw new Error("quota"); } };
  assert.equal(readExpanded("bot:x", broken), undefined);
  assert.doesNotThrow(() => writeExpanded("bot:x", true, broken));
  assert.equal(readExpanded("bot:x", undefined), undefined);
});

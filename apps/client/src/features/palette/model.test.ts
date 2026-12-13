import assert from "node:assert/strict";
import test from "node:test";
import { preview, selectedIndex } from "./model.ts";

test("previews hide internal envelopes and IDs while preserving ordinary brackets", () => {
  const id = "019c6e27-e55b-73d1-87d2-aaaa0000ffff";
  assert.equal(preview(`用户：[唤醒 · 来自 bot ${id} 的提问 m12，不是用户说的] 进度如何？`), "进度如何？");
  assert.equal(preview(`助手：${id} · 运行成功`), "运行成功");
  assert.equal(preview(`标题：${id}`), "");
  assert.equal(preview("[后台任务 #abc 已完成] 通过"), "通过");
  assert.equal(preview("[监听 #abc] 已结束"), "已结束");
  assert.equal(preview("[进度] 保留"), "[进度] 保留");
});

test("selection stays on the same item when remote results arrive ahead of it", () => {
  const items = [{ key: "b:1" }, { key: "g:2" }];
  const key = items[1]!.key;
  items.splice(1, 0, { key: "c:3" });
  assert.equal(selectedIndex(items, key), 2);
  assert.equal(selectedIndex(items, null), 0);
  assert.equal(selectedIndex(items, "missing"), 0);
});

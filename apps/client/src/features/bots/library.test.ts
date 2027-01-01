import assert from "node:assert/strict";
import test from "node:test";
import type { LibraryItem } from "@komo/protocol";
import { formatSize, pickLibrary } from "./library.ts";

const base = { bot: "b", version: 1, starred: false, session: "s", created_at: "", updated_at: "" };
const report: LibraryItem = { ...base, id: "1", title: "七月周报", file: { name: "Report.md", size: 1, preview: "markdown" } };
const board: LibraryItem = { ...base, id: "2", title: "看板", url: "https://example.com/board" };
const ids = (items: LibraryItem[]) => items.map((item) => item.id);

test("标签分开链接和文件，搜索认标题、文件名和网址，不分大小写", () => {
  const all = [report, board];
  assert.deepEqual(ids(pickLibrary(all, "all", "")), ["1", "2"]);
  assert.deepEqual(ids(pickLibrary(all, "links", "")), ["2"]);
  assert.deepEqual(ids(pickLibrary(all, "files", "")), ["1"]);
  assert.deepEqual(ids(pickLibrary(all, "all", " report ")), ["1"]);
  assert.deepEqual(ids(pickLibrary(all, "all", "EXAMPLE")), ["2"]);
  assert.deepEqual(ids(pickLibrary(all, "files", "看板")), []);
});

test("大小写成人看的", () => {
  assert.deepEqual([12, 2048, 3.5 * 1024 * 1024].map(formatSize), ["12 B", "2 KB", "3.5 MB"]);
});

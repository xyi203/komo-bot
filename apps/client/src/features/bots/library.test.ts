import assert from "node:assert/strict";
import test from "node:test";
import type { LibraryItem } from "@komo/protocol";
import { formatSize, groupLibrary, pickLibrary } from "./library.ts";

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

test("星标的在最前，其余按本周、本月、更早的月份分组", () => {
  const at = (id: string, day: string, starred = false): LibraryItem => ({ ...report, id, starred, updated_at: new Date(`${day}T12:00:00`).toISOString() });
  const all = [at("星", "2026-11-03", true), at("今天", "2026-12-25"), at("周一", "2026-12-21"), at("周日", "2026-12-20"), at("上月", "2026-11-30"), at("去年", "2025-12-25")];
  const groups = groupLibrary(all, new Date("2026-12-25T13:00:00")).map((group) => [group.key, ids(group.items)]);
  assert.deepEqual(groups, [
    ["starred", ["星"]],
    ["week", ["今天", "周一"]],
    ["month", ["周日"]],
    ["2026-11", ["上月"]],
    ["2025-12", ["去年"]],
  ]);
});

test("大小写成人看的", () => {
  assert.deepEqual([12, 2048, 3.5 * 1024 * 1024].map(formatSize), ["12 B", "2 KB", "3.5 MB"]);
});

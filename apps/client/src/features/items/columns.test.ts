import assert from "node:assert/strict";
import test from "node:test";
import type { Item } from "@komo/protocol";
import { BOARD_COLUMNS, boardOf } from "./columns.ts";

const item = (id: string, status: Item["status"], updated_at: string, closed_at?: string) => ({ id, status, title: id, revision: 1, created_at: updated_at, updated_at, closed_at }) as Item;

test("没结案的各进各列、一个不丢，结了的单独收着", () => {
  const items = [
    item("a", "planned", "2026-12-20T00:00:00Z"),
    item("b", "in_progress", "2026-12-20T00:00:00Z"),
    item("c", "in_progress", "2026-12-21T00:00:00Z"),
    item("d", "needs_you", "2026-12-20T00:00:00Z"),
    item("e", "waiting", "2026-12-20T00:00:00Z"),
    item("f", "done", "2026-12-25T00:00:00Z", "2026-12-18T00:00:00Z"),
    item("g", "canceled", "2026-12-20T00:00:00Z", "2026-12-19T00:00:00Z"),
  ];
  const board = boardOf(items);
  assert.deepEqual(board.columns.in_progress.map((x) => x.id), ["c", "b"]);
  assert.deepEqual(board.closed.map((x) => x.id), ["g", "f"]);
  assert.equal(BOARD_COLUMNS.reduce((sum, column) => sum + board.columns[column].length, board.closed.length), items.length);
});

test("等你排第一列", () => assert.equal(BOARD_COLUMNS[0], "needs_you"));

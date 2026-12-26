import type { Item, ItemStatus } from "@komo/protocol";

/** 看板的列：没结案的四种状态，要你管的在最前。结了的（做完、放弃）不成列，收在一个按钮里。 */
export const BOARD_COLUMNS = ["needs_you", "in_progress", "waiting", "planned"] as const satisfies readonly ItemStatus[];
export type BoardColumn = (typeof BOARD_COLUMNS)[number];

export interface Board {
  columns: Record<BoardColumn, Item[]>;
  closed: Item[];
}

const newest = (time: (item: Item) => string) => (a: Item, b: Item) => Date.parse(time(b)) - Date.parse(time(a));

/** 按状态分列，列里最近动过的在前；结了的按结案时间倒序。 */
export function boardOf(items: readonly Item[]): Board {
  const board: Board = { columns: { needs_you: [], in_progress: [], waiting: [], planned: [] }, closed: [] };
  for (const item of items) {
    if (item.status === "done" || item.status === "canceled") board.closed.push(item);
    else board.columns[item.status].push(item);
  }
  for (const column of BOARD_COLUMNS) board.columns[column].sort(newest((item) => item.updated_at));
  board.closed.sort(newest((item) => item.closed_at ?? item.updated_at));
  return board;
}

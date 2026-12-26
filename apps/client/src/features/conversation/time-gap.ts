import type { Item } from "./model";

/** 隔多久没说话，再说时上面写一次时间。 */
const GAP_MS = 15 * 60_000;

const span = (item: Item): [string, string] | undefined => {
  if (item.kind === "note") return undefined;
  if (item.kind !== "turn") return [item.at, item.at];
  // 什么也不画的一轮（交回并进了派出卡）不该单独顶出一个时间
  if (!item.users.length && !item.answer && !item.process.length && item.status === "done") return undefined;
  const start = item.users[0]?.at ?? item.start;
  return [start, item.end ?? start];
};

/** 哪些条目上面要写时间：第一条，和离上一条超过 [`GAP_MS`] 的。值是要写的时刻。 */
export function timeDividers(items: readonly Item[]): Map<string, string> {
  const out = new Map<string, string>();
  let last: number | undefined;
  for (const item of items) {
    const at = span(item);
    if (!at) continue;
    const start = Date.parse(at[0]);
    if (last === undefined || start - last > GAP_MS) out.set(item.id, at[0]);
    last = Math.max(last ?? 0, start, Date.parse(at[1]));
  }
  return out;
}

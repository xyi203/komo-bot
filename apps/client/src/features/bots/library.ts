import type { LibraryItem } from "@komo/protocol";

export type LibraryTab = "all" | "links" | "files";

/** 这一类里，标题、文件名或网址含有这段字的；顺序照 Gateway 给的（星标在前，再按时间）。 */
export function pickLibrary(items: readonly LibraryItem[], tab: LibraryTab, query: string): LibraryItem[] {
  const wanted = query.trim().toLowerCase();
  return items.filter(
    (item) => (tab === "all" || (tab === "links") === !!item.url) && [item.title, item.file?.name, item.url].some((text) => text?.toLowerCase().includes(wanted)),
  );
}

export type LibraryGroup = { key: string; items: LibraryItem[] };

/** 按时间分组：星标的单独在最前，然后是本周（周一起）、本月，更早的一个月一组（`key` 是 `YYYY-MM`）。 */
export function groupLibrary(items: readonly LibraryItem[], now = new Date()): LibraryGroup[] {
  const monday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - ((now.getDay() + 6) % 7));
  const monthOf = (date: Date) => `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}`;
  const groups: LibraryGroup[] = [];
  for (const item of items) {
    const at = new Date(item.updated_at);
    const month = monthOf(at);
    const key = item.starred ? "starred" : at >= monday ? "week" : month === monthOf(now) ? "month" : month;
    const last = groups.at(-1);
    if (last?.key === key) last.items.push(item);
    else groups.push({ key, items: [item] });
  }
  return groups;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  return kb < 1024 ? `${Math.round(kb)} KB` : `${(kb / 1024).toFixed(1)} MB`;
}

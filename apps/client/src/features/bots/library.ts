import type { LibraryItem } from "@komo/protocol";

export type LibraryTab = "all" | "links" | "files";

/** 这一类里，标题、文件名或网址含有这段字的；顺序照 Gateway 给的（星标在前，再按时间）。 */
export function pickLibrary(items: readonly LibraryItem[], tab: LibraryTab, query: string): LibraryItem[] {
  const wanted = query.trim().toLowerCase();
  return items.filter(
    (item) => (tab === "all" || (tab === "links") === !!item.url) && [item.title, item.file?.name, item.url].some((text) => text?.toLowerCase().includes(wanted)),
  );
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  return kb < 1024 ? `${Math.round(kb)} KB` : `${(kb / 1024).toFixed(1)} MB`;
}

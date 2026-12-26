import { useSyncExternalStore } from "react";

// 窄屏的 bot 列表抽屉（docs/web.md §18）：开关放在外面，对话页的菜单按钮、`/bots` 这个地址都能打开它。
let open = false;
const listeners = new Set<() => void>();

function set(next: boolean) {
  if (open === next) return;
  open = next;
  for (const listener of listeners) listener();
}

export const openDrawer = () => set(true);
export const closeDrawer = () => set(false);

export function useDrawer(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => open,
    () => false,
  );
}

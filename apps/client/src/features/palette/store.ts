import { useSyncExternalStore } from "react";

// ⌘K 搜索弹窗的开关。侧栏的"搜索"按钮、⌘K 快捷键都只管 `openPalette()` / `togglePalette()`；
// 弹窗本身（`palette.tsx`）渲染在 `app-shell.tsx` 里。
let open = false;
const listeners = new Set<() => void>();

function set(next: boolean) {
  if (next === open) return;
  open = next;
  for (const listener of listeners) listener();
}

export const openPalette = () => set(true);
export const closePalette = () => set(false);

export const togglePalette = () => set(!open);

export function usePaletteOpen(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => open,
    () => false,
  );
}

import { useSyncExternalStore } from "react";

// bot 资料页的开关，照设置弹窗的 store：对话顶栏的名字只管调这里。设置是单独的一页（`/bots/$id/settings`）。
// 默认收起；换对话不关，同一个 bot 的几段对话之间来回切时资料页留着。
let open = false;
const listeners = new Set<() => void>();

function set(next: boolean) {
  open = next;
  for (const listener of listeners) listener();
}

export const openBotPanel = () => set(true);
export const closeBotPanel = () => set(false);
export const toggleBotPanel = () => set(!open);

export function useBotPanelOpen(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => open,
    () => open,
  );
}

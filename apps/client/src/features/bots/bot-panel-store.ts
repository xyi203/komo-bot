import { useSyncExternalStore } from "react";

// bot 面板（docs/redesign-product.md §4.3）的开关与当前标签，照设置弹窗的 store：对话顶栏的名字只管调这里。设置是单独的一页（`/bots/$id/settings`）。
// 每次打开都从「动态」开始。默认收起；换对话不关，同一个 bot 的几段对话之间来回切时面板留着。
export type BotPanelTab = "activity" | "chats";

interface State {
  open: boolean;
  tab: BotPanelTab;
}

let state: State = { open: false, tab: "activity" };
const listeners = new Set<() => void>();

function set(next: State) {
  state = next;
  for (const listener of listeners) listener();
}

export const openBotPanel = () => set({ open: true, tab: "activity" });
export const closeBotPanel = () => set({ ...state, open: false });
export const toggleBotPanel = () => set({ open: !state.open, tab: "activity" });
export const setBotPanelTab = (tab: BotPanelTab) => set({ ...state, tab });

export function useBotPanel(): State {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => state,
    () => state,
  );
}

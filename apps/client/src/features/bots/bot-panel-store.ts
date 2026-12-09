import { useSyncExternalStore } from "react";

// bot 面板（docs/redesign-product.md §4.3）的开关与当前标签，照设置弹窗的 store：对话顶栏的按钮、旧的 `/bots/$id/settings` 地址都只管调这里。
// 默认收起；换对话不关，同一个 bot 的几段对话之间来回切时面板留着。
export const BOT_PANEL_TABS = ["overview", "memory", "settings", "usage", "runs"] as const;
export type BotPanelTab = (typeof BOT_PANEL_TABS)[number];

interface State {
  open: boolean;
  tab: BotPanelTab;
}

let state: State = { open: false, tab: "overview" };
const listeners = new Set<() => void>();

function set(next: State) {
  state = next;
  for (const listener of listeners) listener();
}

export const isBotPanelTab = (value: string): value is BotPanelTab => (BOT_PANEL_TABS as readonly string[]).includes(value);
export const openBotPanel = (tab?: BotPanelTab) => set({ open: true, tab: tab ?? state.tab });
export const closeBotPanel = () => set({ ...state, open: false });
export const toggleBotPanel = () => set({ ...state, open: !state.open });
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

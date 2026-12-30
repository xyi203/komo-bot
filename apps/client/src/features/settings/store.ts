import { useSyncExternalStore } from "react";

// 设置弹窗的开关与当前节（照 ⌘K 的 store）。侧栏的齿轮与 `/settings[/节]` 路由只管 `openSettings()`；
// 弹窗本身（`settings-dialog.tsx`）渲染在 `app-shell.tsx` 里。弹窗关着时节内容不挂载，所以每次打开都重新取数、丢掉没提交的表单。
export const SETTINGS_SECTIONS = ["general", "models", "connect", "permissions", "vault"] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

// 旧的几节（`/settings/mcp` 一类的存量链接）落到现在的哪一节
const LEGACY: Record<string, SettingsSection> = {
  config: "general",
  index: "general",
  gateway: "general",
  about: "general",
  advanced: "general",
  memory: "general",
  mcp: "connect",
  channels: "connect",
  env: "vault",
};

/** 节名认现在的几类，也认旧的；认不出是 `undefined`。 */
export function settingsSectionOf(value: string | undefined): SettingsSection | undefined {
  if (!value) return undefined;
  if ((SETTINGS_SECTIONS as readonly string[]).includes(value)) return value as SettingsSection;
  return Object.hasOwn(LEGACY, value) ? LEGACY[value] : undefined;
}

interface State {
  open: boolean;
  section: SettingsSection;
  /** 「连接」里点开的那个应用，左上角返回清单。 */
  app?: string;
}

let state: State = { open: false, section: "general" };
const listeners = new Set<() => void>();

function set(next: State) {
  state = next;
  for (const listener of listeners) listener();
}

export function openSettings(section?: SettingsSection) {
  set(section ? { open: true, section } : { ...state, open: true });
}
export const closeSettings = () => set({ ...state, open: false });
export const selectSettingsSection = (section: SettingsSection, app?: string) => set({ open: state.open, section, app });

export function useSettingsState(): State {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => state,
    () => state,
  );
}

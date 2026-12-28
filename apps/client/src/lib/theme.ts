import { useSyncExternalStore } from "react";
import { oneOf, readStored, writeStored } from "./storage";

// 外观（深色 / 浅色 / 跟随系统）只存在这个浏览器。颜色全在 styles.css：没有 `data-theme` 就是深色，这里只负责写它。没选过就跟随系统。

export const THEMES = ["dark", "light", "system"] as const;
export type Theme = (typeof THEMES)[number];

const KEY = "komo.theme";
const LIGHT = "(prefers-color-scheme: light)";
const listeners = new Set<() => void>();
let current: Theme = readStored(KEY, oneOf(THEMES), "system");

/** 写在壳的 <head> 里，样式一到就是对的底色，不等脚本加载完再从深色闪成浅色。和下面的 `apply` 同一条规则。 */
export const THEME_BOOT = `try{var t=localStorage.getItem("${KEY}")||"";if(/light/.test(t)||!/dark/.test(t)&&matchMedia("${LIGHT}").matches)document.documentElement.dataset.theme="light"}catch(e){}`;

function apply() {
  const light = current === "light" || (current === "system" && window.matchMedia(LIGHT).matches);
  document.documentElement.dataset.theme = light ? "light" : "dark";
  // 手机状态栏、桌面 PWA 标题栏的颜色跟着底色走
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", light ? "#f5f5f5" : "#1b1b1b");
}

/** 启动时调一次（根路由模块加载时），之后系统外观变了也跟着换。 */
export function initTheme(): void {
  apply();
  window.matchMedia(LIGHT).addEventListener("change", apply);
}

export function useTheme(): [Theme, (next: Theme) => void] {
  const theme = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current,
    () => "system" as Theme,
  );
  const select = (next: Theme) => {
    current = next;
    writeStored(KEY, next);
    apply();
    for (const listener of listeners) listener();
  };
  return [theme, select];
}

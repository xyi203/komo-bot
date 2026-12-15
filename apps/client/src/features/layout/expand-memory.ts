import { useCallback, useState } from "react";
import { browserStore, parseRemembered, readRemembered, writeRemembered, type RememberStore } from "../../lib/remembered.ts";

// 侧栏里可展开的几处（bot 行、它下面的「已完成的后台任务」「已归档」）展开 / 收起由用户决定，记在这个浏览器的 localStorage，
// 按 bot id 存（单键 komo.sidebar.expanded，{ "bot:<id>": true, "finished:<id>": false, ... }），刷新、换路由都照旧。
// 路由只会让它展开、不会让它收起：当前页落在这个 bot 的会话或 worker 下面（inside 有值）且换到了新的一页时，至少展开它，
// 好看见选中的那一行；路由离开不动它。自动展开不写进存储，只有用户点的才记。
// 读写失败（隐私模式、配额）就当没记过，界面照常，只是不记住。

export const EXPANDED_KEY = "komo.sidebar.expanded";
/** 最多记这么多条，超了丢最久没点过的（bot 删了留下的不会越攒越多）。 */
export const EXPANDED_LIMIT = 200;

export type ExpandKind = "bot" | "finished" | "archived";

export function expandId(kind: ExpandKind, bot: string): string {
  return kind + ":" + bot;
}

/** 存着的那份（同 lib/remembered 的格式）。 */
export const parseExpanded = parseRemembered;

export function readExpanded(id: string, store: RememberStore | undefined = browserStore()): boolean | undefined {
  return readRemembered(EXPANDED_KEY, id, store);
}

/** 记用户点的那一下（自动展开不记）。 */
export function writeExpanded(id: string, open: boolean, store: RememberStore | undefined = browserStore(), limit = EXPANDED_LIMIT): void {
  writeRemembered(EXPANDED_KEY, id, open, store, limit);
}

/** 展开状态，连同上一次看到的「路由落在它下面」是哪一页（没落在下面是 null）。 */
export interface ExpandState {
  open: boolean;
  inside: string | null;
}

/** 刚挂上（含刷新）：用户记过的优先，没记过用默认；路由正落在它下面就至少展开。 */
export function initialExpand(stored: boolean | undefined, defaultOpen: boolean, inside: string | null): ExpandState {
  return { open: (stored ?? defaultOpen) || inside !== null, inside };
}

/** 路由变了：换到它下面的新一页就展开；离开或别的变化一律不动（路由不会让它收起）。 */
export function followRoute(prev: ExpandState, inside: string | null): ExpandState {
  if (inside === prev.inside) return prev;
  return { open: prev.open || inside !== null, inside };
}

/** 侧栏一处的展开状态：id 用 expandId，inside 是路由落在它下面时的那一页（通常就是 pathname），不在就 null。 */
export function useExpanded(id: string, inside: string | null, defaultOpen = false): [boolean, (open: boolean) => void] {
  const [state, setState] = useState(() => initialExpand(readExpanded(id), defaultOpen, inside));
  let current = state;
  if (state.inside !== inside) {
    current = followRoute(state, inside);
    setState(current);
  }
  const set = useCallback(
    (open: boolean) => {
      setState((prev) => ({ ...prev, open }));
      writeExpanded(id, open);
    },
    [id],
  );
  return [current.open, set];
}

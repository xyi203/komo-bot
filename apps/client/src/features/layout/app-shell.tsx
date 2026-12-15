import { Outlet, useRouterState } from "@tanstack/react-router";
import { useEffect } from "react";
import { Toaster } from "@/components/toaster";
import { Palette } from "@/features/palette/palette";
import { togglePalette } from "@/features/palette/store";
import { useNarrow } from "@/lib/hooks";
import { useServiceWorker } from "@/lib/pwa";
import { cn } from "@/lib/utils";
import { useViewportVars } from "@/lib/viewport";
import { ViewportDebug } from "@/lib/viewport-debug";
import { SettingsDialog } from "@/features/settings/settings-dialog";
import { openSettings, settingsSectionOf } from "@/features/settings/store";
import { hidesTabBar, isBotListPath } from "./paths";
import { Sidebar, SidebarExpand, useSidebarCollapsed } from "./sidebar";
import { TabBar } from "./tab-bar";

// C2（Electron 壳）给界面的约定见 `komo-desktop.d.ts`：`window.komoDesktop?.onCommandPalette(fn)` 返回取消函数；也会在 window 上派发
// DOM 事件 `komo-desktop:command-palette`。没有桌面壳（`komoDesktop` 不存在）时什么也不做。

/** ⌘K（Windows / Linux 上 Ctrl+K）开关搜索弹窗，并接上桌面壳的菜单命令。 */
function usePaletteShortcut() {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.repeat && event.key.toLowerCase() === "k") {
        event.preventDefault();
        togglePalette();
      }
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("komo-desktop:command-palette", togglePalette);
    const desktop = window.komoDesktop;
    const cancel = desktop?.onCommandPalette?.(togglePalette);
    // 桌面壳的 ⌘, 与菜单栏图标"设置…"：开这里的设置弹窗，不再跳到壳的连接设置页
    const cancelSettings = desktop?.onOpenSettings?.((section) => openSettings(settingsSectionOf(section)));
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("komo-desktop:command-palette", togglePalette);
      cancel?.();
      cancelSettings?.();
    };
  }, []);
}

/**
 * 外壳（docs/web.md §2）：260 宽的灰底侧栏（标志、搜索、Bots、定时、目标、设置）+ 圆角的近白主区，各页都一样；侧栏可收起（记在本机）。
 * 主区放当前路由的页面（没登录时根路由的 `AuthGate` 已经换成登录页，走不到这里）。
 * 窄屏（≤900，docs/web.md「手机与 PWA」）一次只显示一栏：`/bots` 是铺满的 bot 列表，其余是主区；
 * 图标栏换成底部标签栏（bot 的会话与详情页不画，让出整屏）。外壳按可见区域（visualViewport）定高，软键盘弹出时输入框不被遮。
 */
export function AppShell() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  usePaletteShortcut();
  useServiceWorker();
  const narrow = useNarrow();
  useViewportVars(narrow);
  const [collapsed, setCollapsed] = useSidebarCollapsed();
  const page = <Outlet />;
  return (
    <>
      {/* 桌面壳的拖窗口条（只在 macOS 桌面壳里显示，见 styles.css）：要排在最前，后面的按钮才能从拖动区里挖出来 */}
      <div aria-hidden="true" className="titlebar" />
      {narrow ? (
        <div data-app-shell className="fixed inset-x-0 top-[var(--app-top,0px)] flex h-[var(--app-height,100dvh)] flex-col overflow-hidden bg-surface pr-[env(safe-area-inset-right)] pl-[env(safe-area-inset-left)]">
          {isBotListPath(pathname) ? (
            <Sidebar full />
          ) : (
            <main className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto overscroll-contain bg-surface">{page}</main>
          )}
          {!hidesTabBar(pathname) && <TabBar />}
        </div>
      ) : (
        <div className={cn("grid h-svh overflow-hidden bg-ground", collapsed ? "sidebar-collapsed grid-cols-[minmax(0,1fr)]" : "grid-cols-[260px_minmax(0,1fr)]")}>
          {collapsed ? <SidebarExpand onExpand={() => setCollapsed(false)} /> : <Sidebar onCollapse={() => setCollapsed(true)} />}
          <main className="my-2 mr-2 flex min-h-0 min-w-0 flex-col overflow-y-auto rounded-[20px] bg-surface shadow-[0_0_0_1px_var(--color-border)] in-[.sidebar-collapsed]:ml-2">{page}</main>
        </div>
      )}
      <Palette />
      <SettingsDialog />
      <Toaster />
      <ViewportDebug />
    </>
  );
}

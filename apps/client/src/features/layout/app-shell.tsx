import { useConfigModels } from "@komo/api";
import { Outlet, useRouterState } from "@tanstack/react-router";
import { useEffect } from "react";
import { Toaster } from "@/components/toaster";
import { Palette } from "@/features/palette/palette";
import { togglePalette } from "@/features/palette/store";
import { SetupPage } from "@/features/setup/setup-page";
import { needsSetup } from "@/features/setup/setup";
import { useNarrow } from "@/lib/hooks";
import { useServiceWorker } from "@/lib/pwa";
import { useViewportVars } from "@/lib/viewport";
import { ViewportDebug } from "@/lib/viewport-debug";
import { SettingsDialog } from "@/features/settings/settings-dialog";
import { openSettings, settingsSectionOf } from "@/features/settings/store";
import { isBotListPath } from "./paths";
import { Sidebar, useSidebarCollapsed } from "./sidebar";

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
 * 外壳（docs/web.md §2）：288 宽的侧栏加主区，各页都一样；侧栏可收成只有图标与头像的窄栏（记在本机）。
 * 主区放当前路由的页面（没登录时根路由的 `AuthGate` 已经换成登录页，走不到这里）。
 * 窄屏（≤900，docs/web.md「手机与 PWA」）一次只显示一栏：`/bots` 是首页（铺满的侧栏），其余是主区，页头左边一个返回。没有底部标签栏。外壳按可见区域（visualViewport）定高，软键盘弹出时输入框不被遮。
 */
export function AppShell() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  usePaletteShortcut();
  useServiceWorker();
  const narrow = useNarrow();
  useViewportVars(narrow);
  const [collapsed, setCollapsed] = useSidebarCollapsed();
  const page = <Outlet />;
  // 一把模型密钥都没有：先连模型，别的都用不了。读不到配置（连不上、旧 Gateway）照常进
  const models = useConfigModels().data;
  if (models && needsSetup(models)) return <SetupPage config={models} />;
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
        </div>
      ) : (
        <div className="grid h-svh grid-cols-[auto_minmax(0,1fr)] overflow-hidden bg-surface">
          {/* 收起后剩一条窄栏；macOS 桌面壳里红绿灯排到 78，窄栏要更宽才装得下 */}
          <div className={collapsed ? "grid min-h-0 w-16 mac:w-[92px]" : "grid min-h-0 w-72"}>
            <Sidebar collapsed={collapsed} onCollapse={setCollapsed} />
          </div>
          <main className="flex min-h-0 min-w-0 flex-col overflow-y-auto bg-surface">{page}</main>
        </div>
      )}
      <Palette />
      <SettingsDialog />
      <Toaster />
      <ViewportDebug />
    </>
  );
}

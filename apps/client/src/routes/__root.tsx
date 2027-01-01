import { FIRST_SCREEN_BOOT, boot } from "@komo/api";
import type { QueryClient } from "@tanstack/react-query";
import { QueryClientProvider } from "@tanstack/react-query";
import { HeadContent, Outlet, Scripts, createRootRouteWithContext } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { AuthGate } from "@/features/auth/auth-gate";
import { ProtocolBanner } from "@/features/auth/protocol-banner";
import { UpdateBanner } from "@/features/update/update-banner";
import { STALE_SHELL_BOOT } from "@/lib/build-version";
import { LocaleProvider } from "@/lib/i18n";
import { THEME_BOOT, initTheme } from "@/lib/theme";
import appCss from "@/styles.css?url";

export const Route = createRootRouteWithContext<{ queryClient: QueryClient }>()({
  head: () => ({
    meta: [
      { charSet: "utf-8" },
      // viewport-fit=cover：env(safe-area-inset-*) 才有值（iPhone 的主屏幕横条）；
      // interactive-widget=resizes-content：Android Chrome 的软键盘缩小布局视口，输入框不被遮（iOS 靠 app-shell 的 visualViewport 定高）
      { name: "viewport", content: "width=device-width, initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content" },
      { name: "theme-color", content: "#1b1b1b" },
      // 添加到 iOS 主屏幕后以独立窗口打开；状态栏用 default（内容在状态栏下面，不用处理顶部安全区）
      { name: "apple-mobile-web-app-capable", content: "yes" },
      { name: "mobile-web-app-capable", content: "yes" },
      { name: "apple-mobile-web-app-status-bar-style", content: "default" },
      { name: "apple-mobile-web-app-title", content: "Komo" },
      // 这一代网页的构建号：已开着的页面取 `/` 读它，和自己包里的比，不一样就提示刷新（features/update/）
      { name: "komo-build", content: __KOMO_BUILD__ },
      { title: "komo" },
    ],
    links: [
      { rel: "stylesheet", href: appCss },
      { rel: "manifest", href: "/manifest.webmanifest" },
      { rel: "icon", href: "/icon.svg", type: "image/svg+xml" },
      // iOS 只认 PNG 的 apple-touch-icon；这是临时用的桌面图标（带透明边），换正式图标见 docs/web.md
      { rel: "apple-touch-icon", href: "/icon-1024.png" },
    ],
  }),
  shellComponent: RootDocument,
  component: RootComponent,
});

if (typeof window !== "undefined") initTheme();

/** 服务端画首屏时把用到的数据带上；浏览器里它已经在了。 */
function bootData(): string {
  const data = typeof window === "undefined" ? boot() : undefined;
  return data ? `window.__komoBoot=${JSON.stringify(data).replace(/</g, "\\u003c").replace(/\u2028/g, "\\u2028").replace(/\u2029/g, "\\u2029")};` : "";
}

/** 服务端画好的对话一落地就停在最新的那句，不等网页的脚本。 */
const SCROLL_BOOT = `(function(){var e=document.querySelector("[data-chat-scroller]");if(e)e.scrollTop=e.scrollHeight})()`;

// 壳（构建时预渲染的 `_shell.html`）里没有任何带语言的文字：语言是浏览器里的事。
function RootDocument({ children }: { children: ReactNode }) {
  return (
    <html lang={boot()?.locale} suppressHydrationWarning>
      <head>
        <script suppressHydrationWarning dangerouslySetInnerHTML={{ __html: bootData() + STALE_SHELL_BOOT + FIRST_SCREEN_BOOT + ";" + THEME_BOOT }} />
        <HeadContent />
      </head>
      <body>
        {children}
        <script dangerouslySetInnerHTML={{ __html: SCROLL_BOOT }} />
        <Scripts />
      </body>
    </html>
  );
}

function RootComponent() {
  const { queryClient } = Route.useRouteContext();
  return (
    <QueryClientProvider client={queryClient}>
      <LocaleProvider>
        <ProtocolBanner />
        <UpdateBanner />
        <AuthGate>
          <Outlet />
        </AuthGate>
      </LocaleProvider>
    </QueryClientProvider>
  );
}

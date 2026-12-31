import { followGlobalStream, keepOnDevice, markSignedOut, prefetchAuthMe, prefetchBots, setUnauthorizedHandler } from "@komo/api";
import { QueryClient } from "@tanstack/react-query";
import { createRouter } from "@tanstack/react-router";
import { routeTree } from "./routeTree.gen";

export function getRouter() {
  // 401 重试没有意义（要重新登录），其余失败也不自动重试：错误直接显示，重试由界面的按钮触发。
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } },
  });
  // 任何 `/v1/**` 回 401（或 SSE 重连前发现登录失效）：守卫换成登录页。
  setUnauthorizedHandler(() => markSignedOut(queryClient));
  if (typeof window !== "undefined") {
    // 先画这台设备上次存下的，再等新的
    keepOnDevice(queryClient, __KOMO_BUILD__);
    prefetchAuthMe(queryClient);
    prefetchBots(queryClient);
    // 打开就是对话：它的代码不等 bot 列表回来再取
    void import("@/features/session/session-page");
    // 全局事件流（跨会话的变化摘要）：登录后才连，连着时各清单不再定时轮询。
    followGlobalStream(queryClient);
  }
  return createRouter({
    routeTree,
    context: { queryClient },
    scrollRestoration: true,
    defaultPreload: "intent",
  });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof getRouter>;
  }
}

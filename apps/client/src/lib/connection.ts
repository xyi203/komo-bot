import { ApiError, useBots, useHealth } from "@komo/api";
import { useEffect, useState } from "react";
import { useStreamStatus } from "@/lib/stream-status";

/** 断开这么久才提示：切回前台、换网络、Gateway 重启的一小会儿自己就接上了。 */
const NOTICE_AFTER_MS = 5000;

/**
 * 和 Gateway 的连接出了什么问题：`down` 是请求连不上（健康检查或bot 列表取不到；401 不算，那是登录失效，由根路由的 `AuthGate` 接手），
 * `retrying` 是当前对话还停在旧内容上、正在自己重连；都没有、或者才断了一会儿就是 `null`。
 * 侧栏设置按钮上的点与对话页输入框上的提示共用这一份。
 */
export function useConnection(): "down" | "retrying" | null {
  const health = useHealth();
  const bots = useBots();
  const stream = useStreamStatus();
  const unauthorized = bots.isError && bots.error instanceof ApiError && bots.error.unauthorized;
  const down = health.isError || (bots.isError && !unauthorized);
  const problem = down ? "down" : stream === "reconnecting" ? "retrying" : null;
  return useLasting(problem !== null) ? problem : null;
}

/** 持续了 `NOTICE_AFTER_MS` 才算；页面在后台的时间不算，回到前台从头计。 */
function useLasting(active: boolean): boolean {
  const [lasting, setLasting] = useState(false);
  useEffect(() => {
    if (!active) return;
    let timer: ReturnType<typeof setTimeout>;
    const start = () => {
      clearTimeout(timer);
      setLasting(false);
      if (document.visibilityState === "visible") timer = setTimeout(() => setLasting(true), NOTICE_AFTER_MS);
    };
    start();
    document.addEventListener("visibilitychange", start);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", start);
      setLasting(false);
    };
  }, [active]);
  return lasting;
}

import { ApiError, useBots, useHealth } from "@komo/api";
import { useStreamStatus } from "@/lib/stream-status";

/**
 * 和 Gateway 的连接出了什么问题：`down` 是请求连不上（健康检查或bot 列表取不到；401 不算，那是登录失效，由根路由的 `AuthGate` 接手），
 * `retrying` 是当前对话的事件流断了、正在自己重连；都没有就是 `null`。
 * 图标栏设置按钮上的点与对话页输入框上的提示共用这一份。
 */
export function useConnection(): "down" | "retrying" | null {
  const health = useHealth();
  const bots = useBots();
  const stream = useStreamStatus();
  const unauthorized = bots.isError && bots.error instanceof ApiError && bots.error.unauthorized;
  if (health.isError || (bots.isError && !unauthorized)) return "down";
  return stream === "reconnecting" ? "retrying" : null;
}

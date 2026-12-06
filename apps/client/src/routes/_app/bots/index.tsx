import { Navigate, createFileRoute } from "@tanstack/react-router";
import { useNarrow } from "@/lib/hooks";

// `/bots` 只在窄屏上有意义：外壳（app-shell）直接把 bot 列表铺满一屏，这个路由本身不画东西。
// 宽屏上 bot 列表常驻左边，这个地址没有内容，跳到默认 bot。
export const Route = createFileRoute("/_app/bots/")({ component: BotsIndex });

function BotsIndex() {
  return useNarrow() ? null : <Navigate to="/" replace />;
}

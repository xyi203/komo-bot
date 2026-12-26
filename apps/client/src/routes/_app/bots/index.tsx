import { Navigate, createFileRoute } from "@tanstack/react-router";
import { useEffect } from "react";
import { openDrawer } from "@/features/layout/drawer";

// `/bots` 只是个入口：跳到默认 bot；窄屏上顺带拉开 bot 列表（宽屏上列表常驻左边，抽屉开关不起作用）。
export const Route = createFileRoute("/_app/bots/")({ component: BotsIndex });

function BotsIndex() {
  // 换地址会收起抽屉，等跳转落定再打开
  useEffect(() => () => void setTimeout(openDrawer, 50), []);
  return <Navigate to="/" replace />;
}

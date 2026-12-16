import { Navigate, createFileRoute } from "@tanstack/react-router";
import { useEffect } from "react";
import { openBotPanel } from "@/features/bots/bot-panel-store";

// 旧地址：一个 bot 的设置已搬进 bot 面板的「设置」标签（docs/redesign-product.md §4.3）。打开面板并回到这个 bot 的对话。
export const Route = createFileRoute("/_app/bots/$id/settings")({
  component: function Page() {
    const { id } = Route.useParams();
    useEffect(() => openBotPanel("settings"), []);
    return <Navigate to="/bots/$id" params={{ id }} replace />;
  },
});

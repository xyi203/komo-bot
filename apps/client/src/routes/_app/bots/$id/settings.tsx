import { Navigate, createFileRoute } from "@tanstack/react-router";
import { useEffect } from "react";
import { openBotPanel } from "@/features/bots/bot-panel-store";

// 没有单独的设置页，设置在资料页里（docs/web.md §2）；存下来的老地址回对话并打开资料页。
export const Route = createFileRoute("/_app/bots/$id/settings")({
  component: function Settings() {
    const { id } = Route.useParams();
    useEffect(openBotPanel, []);
    return <Navigate to="/bots/$id" params={{ id }} replace />;
  },
});

import { Navigate, createFileRoute } from "@tanstack/react-router";
import { useEffect } from "react";
import { openBotPanel } from "@/features/bots/bot-panel-store";
import { BotSettingsPage } from "@/features/bots/bot-settings-page";
import { useNarrow } from "@/lib/hooks";

// 电脑上是一个 bot 的设置页（docs/web.md §2）；手机上没有这一页，设置在资料页里，回对话并打开资料页。
export const Route = createFileRoute("/_app/bots/$id/settings")({
  component: function Settings() {
    const { id } = Route.useParams();
    return useNarrow() ? <ToPanel id={id} /> : <BotSettingsPage key={id} id={id} />;
  },
});

function ToPanel({ id }: { id: string }) {
  useEffect(openBotPanel, []);
  return <Navigate to="/bots/$id" params={{ id }} replace />;
}

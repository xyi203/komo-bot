import { createFileRoute } from "@tanstack/react-router";
import { BotSettingsPage } from "@/features/bots/bot-settings-page";

// 一个 bot 的设置（docs/web.md §20），从资料页的齿轮进来。
export const Route = createFileRoute("/_app/bots/$id/settings")({
  component: function Page() {
    const { id } = Route.useParams();
    return <BotSettingsPage key={id} id={id} />;
  },
});

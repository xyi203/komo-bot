import { createFileRoute } from "@tanstack/react-router";
import { BotSettingsPage } from "@/features/bots/bot-settings-page";

// 一个 bot 的设置：定义、SOUL.md、MEMORY.md、搜这个 bot 的 Hindsight、主动看看与 Tidy-up。
export const Route = createFileRoute("/_app/bots/$id/settings")({
  component: function Page() {
    const { id } = Route.useParams();
    return <BotSettingsPage id={id} />;
  },
});

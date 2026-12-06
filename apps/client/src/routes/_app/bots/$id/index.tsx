import { createFileRoute } from "@tanstack/react-router";
import { BotPage } from "@/features/bots/bot-page";

// 一个 bot 的主会话（docs/lean.md §9.7）。
export const Route = createFileRoute("/_app/bots/$id/")({
  component: function Page() {
    const { id } = Route.useParams();
    return <BotPage id={id} />;
  },
});

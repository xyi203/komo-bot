import { createFileRoute } from "@tanstack/react-router";
import { BotPage } from "@/features/bots/bot-page";

// 一个 bot 的主会话（docs/lean.md §9.7）。
export const Route = createFileRoute("/_app/bots/$id/")({
  // 打开就是它：和入口一起下，不等跳过来再取
  codeSplitGroupings: [],
  component: function Page() {
    const { id } = Route.useParams();
    return <BotPage id={id} />;
  },
});

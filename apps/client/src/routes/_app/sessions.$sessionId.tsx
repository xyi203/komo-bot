import { useBots } from "@komo/api";
import { Navigate, createFileRoute } from "@tanstack/react-router";
import { SessionPage } from "@/features/session/session-page";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";

// 会话的地址：存量链接、事项 / 定时页里的会话链接、活动面板里的 worker 都落在这里。某个 bot 的主会话跳到 `/bots/$id`，
// 其余（worker、定时触发的、事项绑定的）直接在这里打开，左边仍是 bot 列表。
export const Route = createFileRoute("/_app/sessions/$sessionId")({ component: Page });

function Page() {
  const { sessionId } = Route.useParams();
  const bots = useBots();
  const owner = bots.data?.bots.find((bot) => bot.session === sessionId);
  if (owner) return <Navigate to="/bots/$id" params={{ id: owner.id }} replace />;
  if (bots.data) return <SessionPage sessionId={sessionId} />;
  return (
    <div className="grid h-full place-items-center px-6 text-read text-faint">
      {bots.isError ? m.bots_error({ message: errorText(bots.error) }) : m.sessions_loading()}
    </div>
  );
}

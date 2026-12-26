import { useMatter } from "@komo/api";
import { Navigate, createFileRoute } from "@tanstack/react-router";
import { m } from "@/paraglide/messages.js";

// 网页没有事项页，但推送和 Telegram 里提问的链接是 `/goals/<事项>`：打开它就去提问的那段对话，
// 没有在问的去负责它的 bot 的主对话，查不到回首页。
export const Route = createFileRoute("/_app/goals/$id")({
  component: function Page() {
    const { id } = Route.useParams();
    const matter = useMatter(id);
    if (matter.isPending) return <div className="grid h-full place-items-center px-6 text-read text-faint">{m.sessions_loading()}</div>;
    const session = matter.data?.attention?.question?.session;
    const bot = matter.data?.overview?.bot;
    if (session) return <Navigate to="/sessions/$sessionId" params={{ sessionId: session }} replace />;
    if (bot) return <Navigate to="/bots/$id" params={{ id: bot }} replace />;
    return <Navigate to="/" replace />;
  },
});

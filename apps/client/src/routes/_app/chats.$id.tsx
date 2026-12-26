import { Navigate, createFileRoute } from "@tanstack/react-router";

// 推送和 Telegram 里支线对话的地址（Gateway 的 `chat_url`）是 `/chats/<会话>`。
export const Route = createFileRoute("/_app/chats/$id")({
  component: function Page() {
    const { id } = Route.useParams();
    return <Navigate to="/sessions/$sessionId" params={{ sessionId: id }} replace />;
  },
});

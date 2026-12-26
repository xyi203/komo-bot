import { Navigate, createFileRoute } from "@tanstack/react-router";

// 任务只有它的对话这一页；存下来的老地址转过去。
export const Route = createFileRoute("/_app/activity/worker/$session")({
  component: function Page() {
    const { session } = Route.useParams();
    return <Navigate to="/sessions/$sessionId" params={{ sessionId: session }} replace />;
  },
});

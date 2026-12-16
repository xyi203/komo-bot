import { createFileRoute } from "@tanstack/react-router";
import { WorkerDetailPage } from "@/features/activity/worker-detail";

// 没挂事项的 worker 的详情：动态里点这一行到这里，不直接进会话。
export const Route = createFileRoute("/_app/activity/worker/$session")({
  component: function Page() {
    const { session } = Route.useParams();
    return <WorkerDetailPage session={session} />;
  },
});

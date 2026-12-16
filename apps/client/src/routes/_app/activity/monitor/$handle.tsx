import { createFileRoute } from "@tanstack/react-router";
import { MonitorDetailPage } from "@/features/activity/monitor-detail";

// 监听的详情：动态、事项详情、worker 详情里点一条监听到这里，不直接跳会话。
export const Route = createFileRoute("/_app/activity/monitor/$handle")({
  component: function Page() {
    const { handle } = Route.useParams();
    return <MonitorDetailPage handle={handle} />;
  },
});

import { createFileRoute } from "@tanstack/react-router";
import { ActivityPage } from "@/features/activity/activity-page";

// 「已完成」标签放在地址里（\`?tab=done\`），/goals 重定向过来时直接落在它上面。
export const Route = createFileRoute("/_app/activity/")({
  validateSearch: (search: Record<string, unknown>): { tab?: "done" } => (search.tab === "done" ? { tab: "done" } : {}),
  component: ActivityPage,
});

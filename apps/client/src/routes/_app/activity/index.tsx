import { createFileRoute } from "@tanstack/react-router";
import { ActivityPage } from "@/features/activity/activity-page";

// 「已完成」放在地址里（`?tab=done`），后退、刷新都回得来。
export const Route = createFileRoute("/_app/activity/")({
  validateSearch: (search: Record<string, unknown>): { tab?: "done" } => (search.tab === "done" ? { tab: "done" } : {}),
  component: ActivityPage,
});

import { createFileRoute, redirect } from "@tanstack/react-router";

// 事项已并进动态（docs/web.md「/activity」）：存量链接跳到动态的「已完成」，那里能翻到全部已结事项。
export const Route = createFileRoute("/_app/goals/")({
  beforeLoad: () => {
    throw redirect({ to: "/activity", search: { tab: "done" }, replace: true });
  },
});

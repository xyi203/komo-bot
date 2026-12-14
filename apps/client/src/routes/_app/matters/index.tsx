import { createFileRoute, redirect } from "@tanstack/react-router";

// 旧的事项页：事项已并进动态，存量链接跳过去。
export const Route = createFileRoute("/_app/matters/")({
  beforeLoad: () => {
    throw redirect({ to: "/activity", search: { tab: "done" }, replace: true });
  },
});

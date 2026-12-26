import { createFileRoute, redirect } from "@tanstack/react-router";

// 旧的事项页，存量链接跳到看板。
export const Route = createFileRoute("/_app/matters/")({
  beforeLoad: () => {
    throw redirect({ to: "/goals", replace: true });
  },
});

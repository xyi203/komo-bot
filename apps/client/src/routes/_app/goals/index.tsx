import { Navigate, createFileRoute } from "@tanstack/react-router";

// 没有事项页；存下来的老地址回首页。
export const Route = createFileRoute("/_app/goals/")({ component: () => <Navigate to="/" replace /> });

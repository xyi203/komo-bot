import { Navigate, createFileRoute } from "@tanstack/react-router";

// 没有收件箱页；存下来的老地址回首页。
export const Route = createFileRoute("/_app/activity/")({ component: () => <Navigate to="/" replace /> });

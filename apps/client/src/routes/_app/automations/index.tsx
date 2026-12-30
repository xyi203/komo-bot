import { Navigate, createFileRoute } from "@tanstack/react-router";

// 没有单独的定时页，定时在各个 bot 的资料页里；存下来的老地址回首页。
export const Route = createFileRoute("/_app/automations/")({ component: () => <Navigate to="/" replace /> });

import { createFileRoute } from "@tanstack/react-router";
import { BoardPage } from "@/features/items/board-page";

// 事项看板；`/goals/$id` 的详情画在它里面（宽屏右侧一栏，窄屏整屏）。
export const Route = createFileRoute("/_app/goals")({ component: BoardPage });

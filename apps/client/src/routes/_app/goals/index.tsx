import { createFileRoute } from "@tanstack/react-router";

// 看板本身由外层 `goals/route.tsx` 画，没选中事项时里面没有东西。
export const Route = createFileRoute("/_app/goals/")({ component: () => null });

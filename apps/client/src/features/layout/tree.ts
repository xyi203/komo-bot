import type { TaskSummary } from "@komo/protocol";
import { botKeyOf } from "./paths.ts";

/*
 * 侧栏与 bot 资料页里会话、任务的取舍与次序（纯函数，测试在 tree.test.ts）。
 */

/**
 * 点 bot 行去哪：一律这个 bot 的主对话（`/bots/$id`）。2026-12-16 用户定：展开层里不再有「主对话」一行，bot 行就是它；
 * 不再回到上次开着的支线（支线在展开层里有自己的行）。
 */
export function botRowLink(bot: string) {
  return { to: "/bots/$id", params: { id: bot } } as const;
}

/** 开着的是不是这个 bot 的主对话（`/bots/$id` 或主会话的 `/sessions/$id`）：是的话 bot 行算选中（高亮、aria-current）。设置等子页不算。 */
export function onMainChat(pathname: string, bot: string, mainSession: string): boolean {
  const path = pathname.replace(/\/$/, "");
  if (path === "/sessions/" + mainSession) return true;
  return botKeyOf(path) === bot && path.split("/").length === 3;
}

/** 列得出来的任务：用户派的任务会话；主动看看、watchdog 与定时会话不进（docs/redesign-product.md §5）。 */
const HIDDEN_TITLES = new Set(["主动看看", "watchdog"]);
export function visibleWorkers(workers: readonly TaskSummary[]): TaskSummary[] {
  return workers.filter((worker) => worker.source === "dispatched" && !HIDDEN_TITLES.has(worker.title.trim()));
}

/** 做完交回的 worker（交回或空闲、结论不是没做完 / 受阻）：收进折叠的「做完的」。没做完的留在上面。 */
export function finishedWorker(worker: Pick<TaskSummary, "state" | "outcome">): boolean {
  if (worker.state !== "returned" && worker.state !== "idle") return false;
  return worker.outcome !== "not_completed" && worker.outcome !== "blocked";
}

function workerRank(worker: Pick<TaskSummary, "state" | "outcome">): number {
  if (worker.state === "waiting") return 0;
  if (worker.state === "running") return 1;
  if (worker.outcome === "not_completed" || worker.outcome === "blocked") return 2;
  return 3;
}

function workerTime(worker: Pick<TaskSummary, "started_at" | "ended_at">): number {
  const raw = worker.ended_at ?? worker.started_at;
  if (!raw) return 0;
  const parsed = Date.parse(raw);
  return Number.isNaN(parsed) ? 0 : parsed;
}

/**
 * 资料页里的任务：过滤掉隐藏/非派出会话，不分是谁派的。
 * 顺序：等你处理 → 运行中 → 没做完/受阻 → 已完成/空闲；同档按最近时间倒序。
 */
export function flatSingleWorkers(workers: readonly TaskSummary[]): TaskSummary[] {
  return visibleWorkers(workers)
    .map((worker, index) => ({ worker, index, rank: workerRank(worker), time: workerTime(worker) }))
    .sort((a, b) => a.rank - b.rank || b.time - a.time || a.index - b.index)
    .map((item) => item.worker);
}

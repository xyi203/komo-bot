import type { TaskSummary } from "@komo/protocol";
import { botKeyOf } from "./paths.ts";

/*
 * 侧栏里一个 bot 展开后的那一层（纯函数，测试在 tree.test.ts）。只有两层：bot 行一层（bot 行本身就是主对话，点它进主对话），
 * 展开后全部平铺在第二层——主对话派出的 worker（同一缩进，字色更浅表示派生）、支线对话各自跟着它派出的 worker、
 * 派它的会话不在侧栏里的 worker，最底下两个折叠组：「已完成的后台任务 · n」与「已归档（n）」。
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

/** 进侧栏的 worker：用户派的任务会话；主动看看、watchdog 与定时会话不进（docs/redesign-product.md §5）。 */
const HIDDEN_TITLES = new Set(["主动看看", "watchdog"]);
export function visibleWorkers(workers: readonly TaskSummary[]): TaskSummary[] {
  return workers.filter((worker) => worker.source === "dispatched" && !HIDDEN_TITLES.has(worker.title.trim()));
}

/** 做完交回的 worker（交回或空闲、结论不是没做完 / 受阻）：收进底部的「已完成的后台任务」。没做完的留在上面。 */
export function finishedWorker(worker: Pick<TaskSummary, "state" | "outcome">): boolean {
  if (worker.state !== "returned" && worker.state !== "idle") return false;
  return worker.outcome !== "not_completed" && worker.outcome !== "blocked";
}

export interface BotTree {
  /** 主对话派出、还没做完的 worker。 */
  main: TaskSummary[];
  /** 每段支线对话派出、还没做完的 worker（键是对话 id）。 */
  sides: Map<string, TaskSummary[]>;
  /** 派它的会话不在侧栏里（别的 worker 派的、已归档的对话派的、没记来源的）、还没做完的 worker。 */
  loose: TaskSummary[];
  /** 做完了的 worker（不分谁派的），收在底部的折叠组里。 */
  finished: TaskSummary[];
}

export function botTree(workers: readonly TaskSummary[], mainSession: string, sideIds: readonly string[]): BotTree {
  const tree: BotTree = { main: [], sides: new Map(sideIds.map((id) => [id, []])), loose: [], finished: [] };
  for (const worker of workers) {
    if (finishedWorker(worker)) tree.finished.push(worker);
    else if (worker.dispatched_by === mainSession) tree.main.push(worker);
    else if (worker.dispatched_by && tree.sides.has(worker.dispatched_by)) tree.sides.get(worker.dispatched_by)!.push(worker);
    else tree.loose.push(worker);
  }
  return tree;
}

/** 单 Bot 平铺后台执行区默认显示的条数；超过时折叠并显示「显示全部 / 收起」。 */
export const SINGLE_WORKER_LIMIT = 5;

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
 * 单 Bot 模式平铺的后台执行列表：过滤掉隐藏/非派出会话，不再按主/支线分组，也不拆成折叠的「已完成」。
 * 顺序：等你输入 → 运行中 → 未完成/受阻 → 已完成/空闲；同档按最近时间倒序。
 */
export function flatSingleWorkers(workers: readonly TaskSummary[]): TaskSummary[] {
  return visibleWorkers(workers)
    .map((worker, index) => ({ worker, index, rank: workerRank(worker), time: workerTime(worker) }))
    .sort((a, b) => a.rank - b.rank || b.time - a.time || a.index - b.index)
    .map((item) => item.worker);
}

/** 当前打开的会话如果落在默认折叠线（第 6 条及以后）之内，则自动展开列表。 */
export function shouldExpandSingleWorkers(
  workers: readonly Pick<TaskSummary, "session">[],
  activeSession: string | undefined,
  limit = SINGLE_WORKER_LIMIT,
): boolean {
  if (!activeSession || workers.length <= limit) return false;
  const index = workers.findIndex((worker) => worker.session === activeSession);
  return index >= limit;
}

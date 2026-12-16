import type { TaskSummary } from "@komo/protocol";

/*
 * 侧栏里一个 bot 展开后的那一层（纯函数，测试在 tree.test.ts）。只有两层：bot 行一层，展开后全部平铺在第二层——
 * 主对话、它派出的 worker（同一缩进，字色更浅表示派生）、支线对话各自跟着它派出的 worker、派它的会话不在侧栏里的 worker，
 * 最底下两个折叠组：「已完成的后台任务 · n」与「已归档（n）」。
 */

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

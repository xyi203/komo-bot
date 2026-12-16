import type { AutomationSummary, Matter, MonitorSummary, SessionSummary, TaskSummary } from "@komo/protocol";
import { matchesMonitor } from "../goals/waits.ts";
import type { Waiting } from "./waiting.ts";

// 动态页的两栏（docs/web.md「/activity」）：「追踪中」= 在追踪的事项 + 还在跑 / 在等的东西；「已完成」= 结了的事项与做完的东西。
// 挂在事项下的后台任务、监听、一次性定时归进那个事项那一行，不再单列。

export interface MatterGroup<W> {
  matter: Matter;
  workers: W[];
  /** 还没交回、但各 bot 的活动清单里没有的后台任务会话。 */
  kids: SessionSummary[];
  monitors: MonitorSummary[];
  wakes: AutomationSummary[];
  /** 排序用：已完成是结案时刻，追踪中是里面最近的动静。 */
  time: string;
}

export interface Board<W> {
  tracked: {
    groups: MatterGroup<W>[];
    workers: W[];
    kids: SessionSummary[];
    monitors: MonitorSummary[];
    wakes: AutomationSummary[];
  };
  done: {
    groups: MatterGroup<W>[];
    workers: W[];
    monitors: MonitorSummary[];
  };
}

const TRACKED = new Set(["active", "waiting"]);

/** 一件后台任务归哪个事项：只带一个事项时归它，带多个或没带就不归。 */
export function workerMatter(task: Pick<TaskSummary, "goals">): string | undefined {
  const ids = new Set(task.goals?.map((goal) => goal.id));
  return ids.size === 1 ? task.goals?.[0].id : undefined;
}

/** 后台任务还算「在做」：在跑、在等。 */
export const workerLive = (task: Pick<TaskSummary, "state">) => task.state === "running" || task.state === "waiting";

/** 结案时写下的核对说明（`item done --checked`）：最后一条。 */
export function checkNote(matter: Pick<Matter, "evidence">): string | undefined {
  const notes = (matter.evidence ?? []).flatMap((e) => (e.reference.kind === "check" ? [e.reference.note] : []));
  return notes.at(-1);
}

const latest = (times: (string | undefined)[], fallback: string) =>
  times.reduce<string>((a, b) => (b && Date.parse(b) > Date.parse(a) ? b : a), fallback);

/** 新的在前。 */
export const byTimeDesc = <T>(time: (item: T) => string) => (a: T, b: T) => Date.parse(time(b)) - Date.parse(time(a));

export function buildBoard<W extends { task: TaskSummary }>({
  matters,
  workers,
  waiting,
  monitors,
}: {
  matters: readonly Matter[];
  /** 各 bot 活动里的后台任务（已去掉主动看看之类）。 */
  workers: readonly W[];
  /** `waitingFor(…)` 不带会话的结果：全部等待中的条目。 */
  waiting: Waiting;
  /** 全部监听，含已结束的（结束的进「已完成」）。 */
  monitors: readonly MonitorSummary[];
}): Board<W> {
  const byId = new Map(matters.map((matter) => [matter.id, matter]));
  const groups = new Map<string, MatterGroup<W> & { live: boolean }>();
  const group = (matter: Matter) => {
    let g = groups.get(matter.id);
    if (!g) groups.set(matter.id, (g = { matter, workers: [], kids: [], monitors: [], wakes: [], time: matter.updated_at, live: false }));
    return g;
  };
  // 每个事项都有一行：在追踪的（或还挂着在跑的东西）进追踪中，其余（结了、搁置、不再追踪）进已完成
  for (const matter of matters) group(matter);

  const board: Board<W> = {
    tracked: { groups: [], workers: [], kids: [], monitors: [], wakes: [] },
    done: { groups: [], workers: [], monitors: [] },
  };
  const kidSessions = new Set(waiting.kids.map((kid) => kid.session));
  const seen = new Set<string>();
  for (const worker of workers) {
    const { session, state } = worker.task;
    if (seen.has(session) || state === "archived" || state === "deleted") continue;
    seen.add(session);
    const live = workerLive(worker.task) || kidSessions.has(session);
    const matter = byId.get(workerMatter(worker.task) ?? "");
    if (matter) {
      const g = group(matter);
      g.workers.push(worker);
      g.live ||= live;
    } else (live ? board.tracked.workers : board.done.workers).push(worker);
  }
  // 活动清单里没有的后台任务会话（别的 bot、超出清单长度）：照样列进追踪中，保证「等待中」的都在
  for (const kid of waiting.kids) if (!seen.has(kid.session)) board.tracked.kids.push(kid);
  const monitorMatter = (monitor: MonitorSummary) => matters.find((matter) => matter.triggers?.some((trigger) => matchesMonitor(trigger, monitor)));
  for (const monitor of waiting.monitors) {
    const matter = monitorMatter(monitor);
    if (matter) {
      const g = group(matter);
      g.monitors.push(monitor);
      g.live = true;
    } else board.tracked.monitors.push(monitor);
  }
  // 结束的监听：关联了事项的挂进那个事项那一行（不算在跑），没关联的进「已完成」单列
  for (const monitor of monitors) {
    if (monitor.state !== "ended") continue;
    const matter = monitorMatter(monitor);
    if (matter) group(matter).monitors.push(monitor);
    else board.done.monitors.push(monitor);
  }
  for (const wake of waiting.wakes) {
    const matter = byId.get(wake.item ?? "");
    if (matter) {
      const g = group(matter);
      g.wakes.push(wake);
      g.live = true;
    } else board.tracked.wakes.push(wake);
  }

  for (const g of groups.values()) {
    const { live, ...rest } = g;
    const tracked = live || TRACKED.has(g.matter.state);
    rest.workers.sort((a, b) => Number(workerLive(b.task)) - Number(workerLive(a.task)) || byTimeDesc(workerTime)(a, b));
    rest.time = tracked
      ? latest([...rest.workers.map(workerTime), ...rest.monitors.map((x) => x.started_at), ...rest.kids.map((x) => x.updated_at)], g.matter.updated_at)
      : (g.matter.closed_at ?? g.matter.updated_at);
    (tracked ? board.tracked.groups : board.done.groups).push(rest);
  }
  board.tracked.groups.sort(byTimeDesc((g) => g.time));
  board.done.groups.sort(byTimeDesc((g) => g.time));
  board.tracked.workers.sort(byTimeDesc(workerTime));
  board.done.workers.sort(byTimeDesc(workerTime));
  board.done.monitors.sort(byTimeDesc((x) => x.ended_at ?? x.started_at));
  return board;
}

/** 后台任务的时刻：在跑看开始，交回看交回。 */
export const workerTime = ({ task }: { task: TaskSummary }) => (task.state === "running" ? task.started_at : (task.ended_at ?? task.started_at));

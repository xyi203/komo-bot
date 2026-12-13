import type { TaskSummary } from "@komo/protocol";

export function groupWorkers<T extends { task: TaskSummary }>(
  workers: readonly T[], pending: ReadonlySet<string>, titles: ReadonlyMap<string, string>,
) {
  const seen = new Set<string>();
  const singles: T[] = [];
  const groups = new Map<string, { id: string; title: string; members: T[] }>();
  for (const worker of workers) {
    const { session, state, outcome, goals } = worker.task;
    if (pending.has(session) || seen.has(session) || state === "archived" || state === "deleted") continue;
    seen.add(session);
    const ids = new Set(goals?.map((goal) => goal.id));
    const id = ids.size === 1 ? goals?.[0].id : undefined;
    const title = id && titles.get(id);
    const ended = state === "returned" && outcome !== "blocked" && outcome !== "not_completed";
    if (!id || !title || (state !== "running" && !ended)) {
      singles.push(worker);
      continue;
    }
    const group = groups.get(id);
    if (group) group.members.push(worker);
    else groups.set(id, { id, title, members: [worker] });
  }
  const progress = [];
  for (const { id, title, members } of groups.values()) {
    if (members.length === 1) {
      singles.push(members[0]);
      continue;
    }
    const running = members.filter(({ task }) => task.state === "running");
    const current = running.length ? running : members;
    const time = ({ task }: T) => task.state === "running" ? task.started_at : task.ended_at ?? task.started_at;
    const latest = current.reduce((a, b) => Date.parse(time(a)) >= Date.parse(time(b)) ? a : b);
    progress.push({ id, title, latest, time: time(latest), running: running.length, ended: members.length - running.length });
  }
  return { singles, progress };
}

import type { ActivityAttention, Item, TaskSummary } from "@komo/protocol";

// 动态页的取值助手（docs/web.md「/activity」）。

/** 一件后台任务归哪个事项：只带一个事项时归它，带多个或没带就不归。 */
export function workerMatter(task: Pick<TaskSummary, "goals">): string | undefined {
  const ids = new Set(task.goals?.map((goal) => goal.id));
  return ids.size === 1 ? task.goals?.[0].id : undefined;
}

/** 「等你」的一条点进去的那段对话：提问的会话、停住的那段、提建议的 bot 的主对话（由调用方处理）。没记会话的提问没有。 */
export function attentionSession(item: ActivityAttention): string | undefined {
  if (item.kind === "ask") return item.ask.question.session;
  return item.kind === "intervention" ? item.intervention.session : undefined;
}

/** 后台任务还算「在做」：在跑、在等。 */
export const workerLive = (task: Pick<TaskSummary, "state">) => task.state === "running" || task.state === "waiting";

/** 结案时写下的核对说明（`item done --checked`）：最后一条。 */
export function checkNote(matter: Pick<Item, "evidence">): string | undefined {
  const notes = (matter.evidence ?? []).flatMap((e) => (e.reference.kind === "check" ? [e.reference.note] : []));
  return notes.at(-1);
}

/** 新的在前。 */
export const byTimeDesc = <T>(time: (item: T) => string) => (a: T, b: T) => Date.parse(time(b)) - Date.parse(time(a));

/** 后台任务的时刻：在跑看开始，交回看交回。 */
export const workerTime = ({ task }: { task: TaskSummary }) => (task.state === "running" ? task.started_at : (task.ended_at ?? task.started_at));

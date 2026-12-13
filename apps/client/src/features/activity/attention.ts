import type { BotActivity, MatterActivity, InterventionSummary } from "@komo/protocol";

export function pendingSessions({ asks, interventions }: Pick<BotActivity, "asks" | "interventions">) {
  const sessions = new Set(interventions.map((item) => item.session));
  for (const { question } of asks) if (question.session) sessions.add(question.session);
  return sessions;
}

export function itemIssues(activity: readonly MatterActivity[], pending: readonly InterventionSummary[]) {
  const sessions = new Set(activity.filter((row) => row.waiting).map((row) => row.task.session));
  return pending.filter((issue) => sessions.has(issue.session));
}

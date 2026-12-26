import type { ItemActivity, InterventionSummary } from "@komo/protocol";

export function itemIssues(activity: readonly ItemActivity[], pending: readonly InterventionSummary[]) {
  const sessions = new Set(activity.filter((row) => row.waiting).map((row) => row.task.session));
  return pending.filter((issue) => sessions.has(issue.session));
}

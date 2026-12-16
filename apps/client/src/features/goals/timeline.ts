import type { Matter, MatterActivity, MatterEvent, MatterNote, TaskSummary } from "@komo/protocol";

/**
 * 事项详情的时间线（docs/web.md「/goals/$id」）：把事项历史（建出、换状态）、评论（备注、提问、答复、worker 交回）、
 * 结案时的核对说明、为它派的 worker 排成一条线，旧的在上。只做归并与排序，文案由页面给（paraglide），便于测试。
 */
export type TimelineEntry =
  | { kind: "event"; key: string; at: string; event: MatterEvent }
  | { kind: "note"; key: string; at: string; note: MatterNote }
  | { kind: "check"; key: string; at: string; note: string; session?: string }
  | { kind: "worker"; key: string; at: string; task: TaskSummary; phase: "started" | "finished" };

export function buildTimeline({ matter, events = [], notes = [], activity = [] }: {
  matter: Pick<Matter, "evidence">;
  events?: readonly MatterEvent[];
  notes?: readonly MatterNote[];
  activity?: readonly MatterActivity[];
}): TimelineEntry[] {
  const out: TimelineEntry[] = [];
  events.forEach((event, i) => out.push({ kind: "event", key: "e" + i, at: event.at, event }));
  for (const note of notes) out.push({ kind: "note", key: "n-" + note.id, at: note.created_at, note });
  (matter.evidence ?? []).forEach((evidence, i) => {
    const ref = evidence.reference;
    if (ref.kind === "check") out.push({ kind: "check", key: "c" + i, at: evidence.observed_at, note: ref.note, session: ref.session });
  });
  // 交回了的 worker 有 report 评论就不另起一条「做完了」，免得同一件事出现两次
  const reported = new Set(notes.filter((n) => n.kind === "report" && n.session).map((n) => n.session));
  for (const { task } of activity) {
    if (task.source !== "dispatched") continue;
    out.push({ kind: "worker", key: "ws-" + task.session, at: task.started_at, task, phase: "started" });
    if (task.ended_at && !reported.has(task.session)) out.push({ kind: "worker", key: "wf-" + task.session, at: task.ended_at, task, phase: "finished" });
  }
  // 同一刻：历史（建出 / 换状态）放在同一刻的评论后面——先说做完了什么，再标记完成
  const rank = (e: TimelineEntry) => (e.kind === "event" ? (e.event.kind === "created" ? 0 : 3) : e.kind === "check" ? 2 : 1);
  return out
    .map((entry, index) => ({ entry, index, t: Date.parse(entry.at) }))
    .sort((a, b) => a.t - b.t || rank(a.entry) - rank(b.entry) || a.index - b.index)
    .map(({ entry }) => entry);
}

/** 评论作者归哪个 bot：\`agent:<会话>\` 与 report 的 worker 会话查 \`bots\`；用户写的没有。 */
export function noteBot(note: Pick<MatterNote, "author" | "session">, bots: Readonly<Record<string, string>> = {}): string | undefined {
  if (note.author === "operator") return undefined;
  if (note.author.startsWith("agent:")) return bots[note.author.slice("agent:".length)];
  return note.session ? bots[note.session] : undefined;
}

/** report 正文的第一行当标题，其余当摘要（worker 交回时写的是「标题、状态、最后回复」）。 */
export function splitReport(body: string): { head: string; rest: string } {
  const text = body.trim();
  const cut = text.indexOf("\n");
  return cut < 0 ? { head: text, rest: "" } : { head: text.slice(0, cut).trim(), rest: text.slice(cut + 1).trim() };
}

import { isApiError } from "@komo/api";
import type { Matter, MatterNote, MatterStatus, TaskSummary } from "@komo/protocol";
import { errorText } from "@/lib/errors";
import { formatClock } from "@/lib/format";
import { m } from "@/paraglide/messages.js";
import { getLocale } from "@/paraglide/runtime.js";

// Item 页的小算法（docs/slim.md §6）：没结案（planned / in_progress / waiting / needs_you）都算在追踪，done / canceled 是结案。

export const isClosed = (matter: Pick<Matter, "status">) => matter.status === "done" || matter.status === "canceled";
export const isTracked = (matter: Pick<Matter, "status">) => !isClosed(matter);

/** 一个时刻落在哪一天（本机时区）的短日期。 */
export function formatInstantDay(iso: string): string {
  return new Intl.DateTimeFormat(getLocale(), { month: "short", day: "numeric" }).format(new Date(iso));
}

/** 一个时刻：今天 / 昨天 / 明天只写钟点前缀，其余写月日加钟点（本机时区）。 */
export function formatWhen(iso: string, now = new Date()): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return "";
  const day = Math.round((new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime() - new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()) / 86_400_000);
  const prefix = day === 0 ? m.cron_day_today() : day === 1 ? m.cron_day_tomorrow() : day === -1 ? m.cron_day_yesterday() : formatInstantDay(iso);
  return `${prefix} ${formatClock(at)}`;
}

const STATUS_LABEL: Record<MatterStatus, () => string> = {
  planned: m.goal_display_planned,
  in_progress: m.goal_display_in_progress,
  waiting: m.goal_display_waiting,
  needs_you: m.goal_display_needs_you,
  done: m.goal_display_done,
  canceled: m.goal_display_canceled,
};
export const statusLabel = (status: MatterStatus) => STATUS_LABEL[status]();

/** 说明的第一行（列表里一句话用）。 */
export const firstLine = (text: string | undefined) => (text ?? "").split("\n").find((line) => line.trim())?.trim() ?? "";

/** 一次触发的结果（Automation 运行记录的 `status`，Gateway 给字符串）。 */
export type FiringStatus = "queued" | "ok" | "error" | "waiting" | "skipped";
const FIRING_LABEL: Record<FiringStatus, () => string> = {
  queued: m.cron_firing_queued,
  ok: m.cron_firing_ok,
  error: m.cron_firing_error,
  waiting: m.cron_firing_waiting,
  skipped: m.cron_firing_skipped,
};
export const firingLabel = (status: FiringStatus) => FIRING_LABEL[status]();

/** 活动里一件事的状态：在跑、在等你、做完了、被卡住…… */
export function taskLabel(task: TaskSummary, waiting: boolean): string {
  if (waiting) return m.goal_task_waiting();
  if (task.state === "running") return m.goal_task_running();
  switch (task.outcome) {
    case "done":
      return m.goal_task_done();
    case "blocked":
      return m.goal_task_blocked();
    case "not_completed":
      return m.goal_task_not_completed();
    default:
      return m.goal_task_ended();
  }
}

/** 错误文字：校验失败（时区不对、表达式写错……）时 Gateway 的原话指出了支持值，比通用译文有用。 */
export function serverText(error: unknown): string {
  return isApiError(error) && error.code === "invalid_request" && error.message ? error.message : errorText(error);
}

export { displayTone } from "./status.ts";

const NOTE_KIND_LABEL = {
  note: m.goal_note_kind_note,
  question: m.goal_note_kind_question,
  answer: m.goal_note_kind_answer,
  report: m.goal_note_kind_report,
} as const;
export const noteKindLabel = (note: MatterNote) => NOTE_KIND_LABEL[note.kind]();

/** 评论的作者：`operator`、`agent:<会话>`、`task:<短号>`。 */
export function noteAuthor(note: MatterNote): string {
  if (note.author === "operator") return m.goal_note_author_operator();
  if (note.author.startsWith("task:")) return m.goal_note_author_task({ handle: note.author.slice("task:".length) });
  return m.goal_note_author_agent();
}

import { isSilentReply } from "@/lib/silent-reply";
import { m } from "@/paraglide/messages.js";

/*
 * 「对话」与「worker」的标识（DESIGN.md「对话与 worker」）：
 * - 对话：用户开、用户在里面说话的会话（主对话、支线对话），图标 `chat`。
 * - worker：bot 派出去干活的后台会话（`task.start`，会话 kind = task），图标 `worker`。
 * 定时运行、主动看看这类看不见的后台会话归「运行记录」，不用这两个标识。
 * 状态点叠在图标右下角：worker 运行中陶土橙呼吸、在等你琥珀空心圈、没做完（停了、没完成）红点、交回或空闲中性灰；
 * 对话只在运行中 / 在等你时画点。
 */

/** worker 在界面上的状态（由 `TaskSummary` 的 state 与 outcome 读出）。 */
export type WorkerTone = "running" | "waiting" | "failed" | "done";

/** 存量标题可能带 CLI 的「任务·#短号 」前缀（后端存的标题不改，界面上去掉，短号另作次要信息）。 */
const TASK_PREFIX = /^\s*(?:任务|task)\s*[·・.]?\s*#[0-9a-z]+\s*/i;

/** worker 的显示名：标题本身；没有标题时用短号。 */
export function workerTitle(title: string | undefined, handle?: string): string {
  const clean = (title ?? "").replace(TASK_PREFIX, "").trim();
  return clean || (handle ? `#${handle}` : m.worker_untitled());
}

/** 侧栏预览用的最后一句：去掉 worker 交回时末尾的「状态：完成 / 受阻…」行（状态点已经说了）；不说话的记号换成那句灰字。 */
export function workerPreview(text: string | undefined): string {
  if (isSilentReply(text)) return m.reply_silent();
  return (text ?? "").replace(/\s*(?:状态|status)\s*[:：]\s*\S+\s*$/i, "").trim();
}

export const workerToneLabel = (tone: WorkerTone) =>
  tone === "running" ? m.goal_task_running() : tone === "waiting" ? m.goal_task_waiting() : tone === "failed" ? m.goal_task_not_completed() : m.worker_tone_done();

/** 状态词的字色：颜色留给状态点，字只有没做完用红，其余都是灰。 */
export const workerToneText = (tone: WorkerTone | undefined) => (tone === "failed" ? "text-negative" : "text-muted");

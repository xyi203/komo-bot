import type { JobSummary } from "@komo/protocol";
import type { WorkerTone } from "@/features/sessions/worker";
import { formatElapsed } from "@/lib/format";
import { m } from "@/paraglide/messages.js";

/**
 * 后台作业（转后台的 bash 命令、让出的脚本）怎么结束的，按语言无关的形状给界面翻译。Gateway 的
 * `detail` 是给模型看的中文句子，界面不拿它当状态。
 */
export type JobEnd =
  | { kind: "exit"; code?: number }
  | { kind: "signal" }
  | { kind: "timeout" }
  | { kind: "stopped" }
  | { kind: "interrupted" }
  | { kind: "failed" }
  | { kind: "other"; reason?: string };

/** 退出码：新 Gateway 给 `exit_code`；老登记只在 `detail` 里写着 `exit=N`，从那里认出来。 */
export function exitCode(job: Pick<JobSummary, "exit_code" | "detail">): number | undefined {
  if (typeof job.exit_code === "number") return job.exit_code;
  const hit = /exit=(-?\d+)/.exec(job.detail ?? "");
  return hit ? Number(hit[1]) : undefined;
}

export function jobEnd(job: Pick<JobSummary, "state" | "reason" | "exit_code" | "detail" | "output">): JobEnd | undefined {
  if (job.state !== "ended") return undefined;
  switch (job.reason) {
    case "exit": {
      const code = exitCode(job);
      if (code !== undefined) return { kind: "exit", code };
      // 新登记（带 output）没有退出码就是被信号终止；老登记分不出来，只说退出了。
      return job.output !== undefined ? { kind: "signal" } : { kind: "exit" };
    }
    case "timeout":
      return { kind: "timeout" };
    case "stopped":
    case "cancelled":
      return { kind: "stopped" };
    case "interrupted":
    case "shutdown":
      return { kind: "interrupted" };
    case "failed":
      return { kind: "failed" };
    default:
      return { kind: "other", reason: job.reason };
  }
}

/** 退出码非 0、超时、失败算没成；停掉、中断不算失败也不算成。 */
export function jobEndTone(end: JobEnd): "done" | "failed" | "off" {
  switch (end.kind) {
    case "exit":
      return end.code === undefined || end.code === 0 ? "done" : "failed";
    case "signal":
    case "timeout":
    case "failed":
      return "failed";
    default:
      return "off";
  }
}

export function jobEndText(end: JobEnd): string {
  switch (end.kind) {
    case "exit":
      return end.code === undefined ? m.job_end_exit_plain() : m.job_end_exit({ code: end.code });
    case "signal":
      return m.job_end_signal();
    case "timeout":
      return m.job_end_timeout();
    case "stopped":
      return m.job_end_stopped();
    case "interrupted":
      return m.job_end_interrupted();
    case "failed":
      return m.job_end_failed();
    case "other":
      return m.activity_job_ended({ reason: end.reason || "—" });
  }
}

/** 一句状态：在跑的是已跑多久，结束的是怎么结束的。 */
export function jobStatusText(job: JobSummary, now: number): string {
  const end = jobEnd(job);
  return end ? jobEndText(end) : m.activity_job_running({ elapsed: formatElapsed(job.started_at, now) });
}

export function jobTone(job: JobSummary): WorkerTone {
  const end = jobEnd(job);
  if (!end) return "running";
  return jobEndTone(end) === "failed" ? "failed" : "done";
}

/** worker 详情查不到时怎么办：这个 id 其实是一段对话就转过去，否则说明可能已删除。 */
export function workerFallback(summary: { kind: string } | undefined): "chat" | "gone" {
  return summary && summary.kind !== "task" ? "chat" : "gone";
}

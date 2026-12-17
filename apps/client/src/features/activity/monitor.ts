import type { MonitorSummary } from "@komo/protocol";

/**
 * 监听怎么结束的，按语言无关的形状给界面翻译（docs/web.md「/activity/monitor/$handle」）。Gateway 的
 * `detail` 是给模型看的中文句子，界面不拿它当状态，只在详情里原样附上。
 */
export type MonitorEnd =
  | { kind: "exit"; code?: number }
  | { kind: "signal" }
  | { kind: "timeout" }
  | { kind: "stopped" }
  | { kind: "interrupted" }
  | { kind: "failed" }
  | { kind: "limit" }
  | { kind: "other"; reason?: string };

/** 退出码：新 Gateway 给 `exit_code`；老登记只在 `detail` 里写着 `exit=N`，从那里认出来。 */
export function exitCode(monitor: Pick<MonitorSummary, "exit_code" | "detail">): number | undefined {
  if (typeof monitor.exit_code === "number") return monitor.exit_code;
  const hit = /exit=(-?\d+)/.exec(monitor.detail ?? "");
  return hit ? Number(hit[1]) : undefined;
}

export function monitorEnd(monitor: Pick<MonitorSummary, "state" | "reason" | "exit_code" | "detail" | "output">): MonitorEnd | undefined {
  if (monitor.state !== "ended") return undefined;
  switch (monitor.reason) {
    case "exit": {
      const code = exitCode(monitor);
      if (code !== undefined) return { kind: "exit", code };
      // 新登记（带 output）没有退出码就是被信号终止；老登记分不出来，只说退出了。
      return monitor.output !== undefined ? { kind: "signal" } : { kind: "exit" };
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
    case "start_failed":
      return { kind: "failed" };
    case "flood":
    case "limit":
      return { kind: "limit" };
    default:
      return { kind: "other", reason: monitor.reason };
  }
}

/**
 * Gateway 原话（`detail`，写死中文给模型看）和按界面语言显示的状态说的是不是同一句：去掉所有空白后逐字相同就算。
 * 中文界面下多数结束原因两句一模一样，只显示一句；英文界面或原话多了信息（时限几分钟、出错原因）照旧两句都显示。
 */
export function sameSentence(a: string | undefined, b: string | undefined): boolean {
  const squash = (text: string | undefined) => (text ?? "").replace(/\s+/gu, "");
  return squash(a) !== "" && squash(a) === squash(b);
}

/** 状态旁边还要不要附上 Gateway 原话：没有、或与状态是同一句时不附。 */
export function extraDetail(status: string, detail: string | undefined): string | undefined {
  const text = detail?.trim();
  if (!text || sameSentence(status, text)) return undefined;
  return text;
}

/** 退出码非 0、超时、失败、刷屏算没成；停掉、中断不算失败也不算成。 */
export function monitorEndTone(end: MonitorEnd): "done" | "failed" | "off" {
  switch (end.kind) {
    case "exit":
      return end.code === undefined || end.code === 0 ? "done" : "failed";
    case "signal":
    case "timeout":
    case "failed":
    case "limit":
      return "failed";
    default:
      return "off";
  }
}

/** 短号比对：带不带 `#`、大小写都认。 */
export function findMonitor<T extends Pick<MonitorSummary, "handle">>(monitors: readonly T[] | undefined, handle: string): T | undefined {
  const want = handle.replace(/^#/, "").toLowerCase();
  return monitors?.find((monitor) => monitor.handle.replace(/^#/, "").toLowerCase() === want);
}

/**
 * 监听所在会话叫什么，和 Gateway 给动态列表算的一样（service/activity.rs 的 session_place）：
 * 某个 bot 的主对话叫 bot 名，别的会话用标题；都没有返回 undefined（调用方显示「未知会话」）。
 */
export function placeName(session: string | undefined, bots: readonly { session: string; name: string }[] | undefined, summary?: { kind: string; title?: string | null }): string | undefined {
  if (!session) return undefined;
  const bot = bots?.find((row) => row.session === session);
  if (bot) return bot.name;
  if (summary?.kind === "main") return undefined;
  return summary?.title?.trim() || undefined;
}

export function placeTarget(session: string, kind?: string): { worker: string } | { session: string } | { automations: true } {
  if (kind === "cron") return { automations: true };
  return kind === "task" ? { worker: session } : { session };
}

/** worker 详情查不到时怎么办：这个 id 其实是一段对话就转过去，否则说明可能已删除。 */
export function workerFallback(summary: { kind: string } | undefined): "chat" | "gone" {
  return summary && summary.kind !== "task" ? "chat" : "gone";
}

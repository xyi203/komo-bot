import type { AutomationSummary, JobSummary, SessionSummary } from "@komo/protocol";

/** 「等待中」的三类来源：一次性 automation、后台作业、后台任务会话。 */
export interface WaitingSources {
  automations?: readonly AutomationSummary[];
  jobs?: readonly JobSummary[];
  sessions?: readonly SessionSummary[];
}

export interface Waiting {
  /** 待触发的一次性 automation。 */
  wakes: AutomationSummary[];
  /** 还在跑的后台作业（转后台的 bash 与让出的脚本）。 */
  jobs: JobSummary[];
  /** 还没交回的后台任务会话。 */
  kids: SessionSummary[];
}

/**
 * 「等待中」的唯一筛选：对话顶栏的弹层传 `session` 只看这段对话，不传看全部。
 * `live` 是会话还没结束的判断（`sessionUnfinished`），由调用方给，保持这里不依赖运行时模块。
 */
export function waitingFor(sources: WaitingSources, live: (session: SessionSummary) => boolean, session?: string): Waiting {
  const mine = (owner: string | undefined) => session === undefined || owner === session;
  return {
    wakes: (sources.automations ?? []).filter((a) => a.kind === "once" && a.state === "pending" && mine(a.session)),
    jobs: (sources.jobs ?? []).filter((x) => x.state !== "ended" && mine(x.session)),
    kids: (sources.sessions ?? []).filter((s) => s.kind === "task" && live(s) && mine(s.home)),
  };
}

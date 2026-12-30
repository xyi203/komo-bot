import type { JobSummary, SessionSummary } from "@komo/protocol";

/** 后台在做的事的两类来源：后台作业、后台任务会话。 */
export interface WaitingSources {
  jobs?: readonly JobSummary[];
  sessions?: readonly SessionSummary[];
}

export interface Waiting {
  /** 还在跑的后台作业（转后台的 bash 与让出的脚本）。 */
  jobs: JobSummary[];
  /** 还没交回的后台任务会话。 */
  kids: SessionSummary[];
}

/**
 * 「还在做什么」的唯一筛选：传 `session` 只看这段对话，不传看全部。
 * `live` 是会话还没结束的判断（`sessionUnfinished`），由调用方给，保持这里不依赖运行时模块。
 */
export function waitingFor(sources: WaitingSources, live: (session: SessionSummary) => boolean, session?: string): Waiting {
  const mine = (owner: string | undefined) => session === undefined || owner === session;
  return {
    jobs: (sources.jobs ?? []).filter((x) => x.state !== "ended" && mine(x.session)),
    kids: (sources.sessions ?? []).filter((s) => s.kind === "task" && live(s) && mine(s.home)),
  };
}

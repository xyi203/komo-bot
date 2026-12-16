import type { AutomationSummary, MonitorSummary, SessionSummary } from "@komo/protocol";

/** 「等待中」的三类来源：一次性 automation、监听、后台任务会话。 */
export interface WaitingSources {
  automations?: readonly AutomationSummary[];
  monitors?: readonly MonitorSummary[];
  sessions?: readonly SessionSummary[];
}

export interface Waiting {
  /** 待触发的一次性 automation。 */
  wakes: AutomationSummary[];
  /** 还活着的监听（含转后台的 bash）。 */
  monitors: MonitorSummary[];
  /** 还没交回的后台任务会话。 */
  kids: SessionSummary[];
}

/**
 * 「等待中」的唯一筛选：对话顶栏的弹层传 `session` 只看这段对话，动态页不传、看全部。
 * 两边共用这一个函数，所以某段对话「等待中」里的每一条一定也在动态「追踪中」。
 * `live` 是会话还没结束的判断（`sessionUnfinished`），由调用方给，保持这里不依赖运行时模块。
 */
export function waitingFor(sources: WaitingSources, live: (session: SessionSummary) => boolean, session?: string): Waiting {
  const mine = (owner: string | undefined) => session === undefined || owner === session;
  return {
    wakes: (sources.automations ?? []).filter((a) => a.kind === "once" && a.state === "pending" && mine(a.session)),
    monitors: (sources.monitors ?? []).filter((x) => x.state !== "ended" && mine(x.session)),
    kids: (sources.sessions ?? []).filter((s) => s.kind === "task" && live(s) && mine(s.home)),
  };
}

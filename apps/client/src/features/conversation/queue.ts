import type { Turn } from "./model";

/*
 * 对话末尾的「在跑 / 排队」怎么摆（纯函数，测试在 queue.test.ts）：
 * - 同一时刻只有一个活的加载指示（Komo 轨道）：跟在正在跑的那一轮末尾；没有一轮在跑、但有 Run 在跑或有排队时，放在正文末尾。
 * - 排队中的输入在轮到它之前事件流里只有 `run.accepted` / `run.queued`，没有正文（`message.user` 要等 `run.started`），
 *   所以排队的那几轮不再各自画「排队中 + 三点」：
 *   - 这个页面自己发的（待发气泡记着提交回来的 run）：气泡照常显示原话，气泡下面一行灰字「排队中」；
 *   - 别的设备发的、刷新前发的：原话向 Gateway 要（`GET /v1/sessions/{id}/queue`，按 run 对上），同样画成气泡 + 灰字「排队中」；
 *   - 还是对不上的（唤醒之类内部输入、老 Gateway 没有这个接口）：合成一行灰字「N 条在排队」，条数不丢。
 */

/** Gateway 给的一条排队原话（`QueuedInput` 里这里要用到的几格）。 */
export interface KnownQueued {
  run: string;
  text: string;
  images?: number;
}

/** 待发气泡里这里要用到的几格（`thread.tsx` 的 `PendingSend`）。 */
export interface PendingLike {
  id: string;
  state: "sending" | "sent" | "failed";
  /** 提交成功后 Gateway 回的 run。 */
  run?: string;
}

export interface LiveLayout {
  /** 带加载指示的那一轮（最后一轮在跑的）；没有就是 null。 */
  liveRun: string | null;
  /** 没有一轮在跑、但还在忙（有 Run 在跑还没折出那一轮，或有排队）：加载指示放在正文末尾。 */
  tailMark: boolean;
  /** 只有排队、什么都还没有的那几轮：不画。 */
  hiddenRuns: Set<string>;
  /** 气泡下面写「排队中」的待发气泡。 */
  queuedPending: Set<string>;
  /** 排队中、对不上本页气泡、但 Gateway 给了原话的：按排队顺序画成气泡 + 「排队中」。 */
  queuedTexts: KnownQueued[];
  /** 排队中、既对不上本页气泡也没有原话的条数：合成一行灰字。 */
  unknownQueued: number;
}

const blankQueued = (turn: Turn) => turn.status === "queued" && !turn.users.length && !turn.process.length && !turn.answer;

/** 只有排队、什么都还没有的那几轮的 run（向 Gateway 要原话用）。 */
export function queuedRuns(turns: readonly Turn[]): string[] {
  return turns.filter(blankQueued).map((turn) => turn.run);
}

export function liveLayout(turns: readonly Turn[], pending: readonly PendingLike[], busy: boolean, known: readonly KnownQueued[] = []): LiveLayout {
  const running = turns.filter((turn) => turn.status === "running");
  const liveRun = running.length ? running[running.length - 1].run : null;
  const queued = turns.filter(blankQueued);
  const hiddenRuns = new Set(queued.map((turn) => turn.run));
  const started = new Set(running.map((turn) => turn.run));
  const queuedPending = new Set<string>();
  const claimed = new Set<string>();
  for (const p of pending) {
    if (p.state !== "sent") continue;
    // 提交成功、话还没出现在正文里：要么它那一轮在排队，要么有别的一轮在跑（插话等着被并进去）
    if (p.run && started.has(p.run)) continue;
    if ((p.run && hiddenRuns.has(p.run)) || busy || queued.length > 0) {
      queuedPending.add(p.id);
      if (p.run) claimed.add(p.run);
    }
  }
  // 对不上气泡的排队轮：先扣掉没带 run（老 Gateway）却已标了排队的气泡，免得一条算两次
  const loosePending = [...queuedPending].filter((id) => !pending.find((p) => p.id === id)?.run).length;
  const unclaimed = queued.filter((turn) => !claimed.has(turn.run));
  const queuedTexts = unclaimed.flatMap((turn) => known.find((k) => k.run === turn.run) ?? []);
  const unknownQueued = Math.max(0, unclaimed.length - queuedTexts.length - loosePending);
  return { liveRun, tailMark: !liveRun && (busy || queued.length > 0), hiddenRuns, queuedPending, queuedTexts, unknownQueued };
}

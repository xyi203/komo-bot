import type { Delta } from "@komo/api";
import { isSilentReply, maybeSilentReply } from "@/lib/silent-reply";
import { m } from "@/paraglide/messages.js";
import { BotBubble } from "./bubble";
import { InlineProcess, LiveMark } from "./inline-process";
import type { Turn } from "./model";
import { Said } from "./said";
import { ReplyTools } from "./tools";

/**
 * 一轮（一条 Run）：用户的话在上，bot 的话在下。思考、工具调用、文件改动不在对话里
 * （执行记录里看，`features/process/`）；跑着时末尾是「正在处理」（整段对话只在正在跑的那一轮画一个）。
 * 失败 / 被取消时在回复的位置给一句说明。没有东西可画的一轮由 `thread.tsx` 先去掉（`visible.ts`）。
 */
export function TurnView({
  turn,
  delta,
  always,
  liveMark = false,
}: {
  turn: Turn;
  delta: Delta | null;
  always: boolean;
  /** 这一轮末尾带「正在处理」：整段对话同一时刻只有一轮带（`queue.ts` 的 `liveLayout`）。 */
  liveMark?: boolean;
}) {
  const live = turn.status === "running" || turn.status === "queued";
  const mine = live && !turn.answer && delta?.run === turn.run ? delta : null;
  // 流到一半像是记号的开头（N、NO_RE…）先不显示，免得闪一下 NO_REPLY
  const streaming = !!mine?.text && !maybeSilentReply(mine.text);
  // 不值得转告的一轮（回答整段是 NO_REPLY）：不把记号当正文，收成一行灰字
  const silent = !live && !!turn.answer && isSilentReply(turn.answer.text);
  const answer = !silent && turn.answer?.text.trim() ? turn.answer.text : undefined;
  return (
    <section className="group/msg mb-5">
      {turn.users.map((user, i) => (
        <Said key={i} text={user.text} at={user.at} />
      ))}
      {silent ? <p className="m-0 mt-3 text-small text-faint">{m.reply_silent()}</p> : <InlineProcess turn={turn} />}
      {answer ? <BotBubble text={answer} className="mt-3" /> : streaming && <BotBubble text={mine.text} streaming className="mt-3" />}
      {liveMark && <LiveMark working={!streaming} />}
      {!live && answer && <ReplyTools text={answer} always={always} />}
      {turn.status === "failed" && <p className="mt-4 mb-1 text-label text-negative">{m.turn_failed_note({ reason: turn.reason ?? m.turn_no_reason() })}</p>}
      {turn.status === "cancelled" && <p className="mt-4 mb-1 text-label text-muted">{m.turn_cancelled_note()}</p>}
    </section>
  );
}

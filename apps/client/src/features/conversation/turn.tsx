import { Markdown } from "@/components/markdown";
import { ChangesCard } from "@/features/changes/changes-card";
import { RunReceipts } from "./background-reply";
import { MemoryReceipt } from "./memory-receipt";
import { m } from "@/paraglide/messages.js";
import type { SessionSummary } from "@komo/protocol";
import type { ChatReceipt } from "./receipts";
import { formatStamp } from "@/lib/format";
import { answeredQuestion, wakeHeaderOf } from "./events";
import { botMailOf } from "@/features/bots/mail";
import { BotMailCard } from "./bot-mail-card";
import { UserBubble, WakeNotice } from "./user-bubble";
import { InlineProcess, LiveMark } from "./inline-process";
import { useConversation } from "./context";
import type { Turn } from "./model";
import { ReplyTools } from "./tools";
import type { Delta } from "@komo/api";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { isSilentReply, maybeSilentReply } from "@/lib/silent-reply";

/**
 * 一轮（一条 Run）：用户的话在上，Komo 的回复在下，回复下面一行悬停工具（`tools.tsx`）。
 * 过程（思考、工具调用、中间说的话）按时间顺序排在回复上方（[`InlineProcess`]，照 Claude Desktop）；
 * 跑着时回复末尾是 Komo 轨道（大圆不动、两个小圆绕着转；整段对话只在正在跑的那一轮画一个）。召回、轨迹、改动的细节在右侧的过程面板（`features/process/`）。
 * 失败 / 被取消时在回复的位置给一句说明。
 */
export function TurnView({
  turn,
  delta,
  always,
  receipts,
  kids,
  liveMark = false,
}: {
  turn: Turn;
  receipts?: ChatReceipt[];
  kids: readonly SessionSummary[];
  delta: Delta | null;
  always: boolean;
  /** 这一轮末尾带 Komo 轨道：整段对话同一时刻只有一轮带（`queue.ts` 的 `liveLayout`）。 */
  liveMark?: boolean;
}) {
  const { changes, memoryChanges, review } = useConversation();
  const live = turn.status === "running" || turn.status === "queued";
  const changesOfRun = changes.get(turn.run);
  const card = changesOfRun && !live ? <ChangesCard changes={changesOfRun} onReview={review} /> : null;
  // 有过程可看（思考、调用、召回……）才有"看过程"；只有一句回复的一轮没有
  const hasProcess = turn.process.length > 0 || !!changesOfRun?.files.length;
  const showTools = !live && (!!turn.answer || hasProcess);
  const mine = live && !turn.answer && delta?.run === turn.run ? delta : null;
  const streaming = !!mine?.text;
  // 不值得转告的一轮（回答整段是 NO_REPLY）：不把记号当正文，整轮收成一行灰字，点开看过程
  const silent = !live && !!turn.answer && isSilentReply(turn.answer.text);

  if (!live && turn.status === "done" && !turn.users.length && !turn.answer && !hasProcess && !receipts && !memoryChanges.has(turn.run)) return null;
  return (
    <section className="group/msg mb-5">
      {turn.users.map((u, i) => {
        const answer = answeredQuestion(u.text);
        if (answer) return (
          <div key={i} className="mt-4 rounded-card bg-raised px-4 py-3 shadow-ring [overflow-wrap:anywhere]">
            <p className="text-label whitespace-pre-wrap text-muted">{answer.question}</p>
            <div className="mt-1 flex flex-wrap items-baseline justify-between gap-x-2">
              <p className="text-read font-medium whitespace-pre-wrap">{m.ask_saved({ answer: answer.answer })}</p>
              <time dateTime={u.at} className="text-small text-muted tabular-nums">{formatStamp(u.at)}</time>
            </div>
          </div>
        );
        const mail = botMailOf(u.text);
        if (mail) return <BotMailCard key={i} mail={mail} className="mt-4 mb-2" />;
        const wake = wakeHeaderOf(u.text);
        return wake ? <WakeNotice key={i} header={wake} text={u.text} className="mt-4 mb-2" /> : <UserBubble key={i} text={u.text} at={u.at} />;
      })}
      {silent ? <SilentReply turn={turn} /> : <InlineProcess turn={turn} streaming={streaming} thinking={mine?.thinking} />}
      {turn.answer ? (
        !silent && <Markdown text={turn.answer.text} className="mt-4" />
      ) : (
        // 流到一半像是记号的开头（N、NO_RE…）先不显示，免得闪一下 NO_REPLY
        streaming && !maybeSilentReply(mine?.text) && <Markdown text={mine?.text ?? ""} className="streaming mt-4" />
      )}
      {liveMark && <LiveMark />}
      {card}
      {!live && memoryChanges.get(turn.run) && <MemoryReceipt run={memoryChanges.get(turn.run)!} />}
      {receipts && <RunReceipts receipts={receipts} kids={kids} />}
      {turn.status === "failed" && <p className="mt-4 mb-1 text-label text-negative">{m.turn_failed_note({ reason: turn.reason ?? m.turn_no_reason() })}</p>}
      {turn.status === "cancelled" && <p className="mt-4 mb-1 text-label text-muted">{m.turn_cancelled_note()}</p>}
      {showTools && <ReplyTools text={turn.answer?.text} run={hasProcess ? turn.run : undefined} always={always} />}
    </section>
  );
}

/**
 * 不值得转告的一轮（定时、监听、worker 交回唤醒后 bot 回了 NO_REPLY）：整轮收成一行灰色小字，
 * 有过程时点开就是平常那份过程（思考、调用、中间的话、插进来的唤醒），一样都不少，只是默认收着。
 */
function SilentReply({ turn }: { turn: Turn }) {
  const [open, setOpen] = useState(false);
  if (!turn.process.length) return <p className="mt-3 flex min-h-7 items-center gap-2 text-small text-faint"><Icon name="check" />{m.reply_silent()}</p>;
  return (
    <div className="mt-3">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="group/silent flex min-h-7 cursor-pointer items-center gap-2 text-left text-small text-faint hover:text-text focus-visible:text-text"
      >
        <span className="group-hover/silent:hidden group-focus-visible/silent:hidden group-aria-expanded/silent:hidden">
          <Icon name="check" />
        </span>
        <Icon name={open ? "chev-up" : "down"} className="hidden group-hover/silent:block group-focus-visible/silent:block group-aria-expanded/silent:block" />
        {m.reply_silent()}
      </button>
      {open && <div className="process-in pl-6"><InlineProcess turn={turn} streaming={false} /></div>}
    </div>
  );
}

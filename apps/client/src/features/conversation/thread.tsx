import { Fragment, useMemo } from "react";
import { useConversation } from "./context";
import { chatItems } from "./receipts";
import type { Delta } from "@komo/api";
import { Spinner } from "@/components/spinner";
import { Icon } from "@/components/icon";
import { LiveMark } from "./inline-process";
import { useNow } from "@/lib/hooks";
import { formatElapsed } from "@/lib/format";
import { sessionTitle } from "@/features/sessions/title";
import type { RunReceipt, SessionSummary } from "@komo/protocol";
import { Link } from "@tanstack/react-router";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { isSilentReply } from "@/lib/silent-reply";
import type { Turn, View } from "./model";
import { AttachmentList, splitAttachments } from "./attachments";
import { answeredQuestion, wakeHeaderOf } from "./events";
import { botMailOf, sentMailOf } from "@/features/bots/mail";
import { SentMailLine } from "./bot-mail-card";
import { ReplyView } from "./reply";
import { TurnView } from "./turn";
import { TimeDivider } from "./bubble";
import { timeDividers } from "./time-gap";
import { Said } from "./said";
import { hasSomethingToShow, isOwnerEdit } from "./visible";
import { liveLayout, type KnownQueued } from "./queue";

/** 给模型看的唤醒提示：对话里不画。用户对提问的答复、别的 bot 的来信也从唤醒来，那是要画的。 */
const isPrompt = (text: string) => !!wakeHeaderOf(text) && !answeredQuestion(text) && !botMailOf(text);

export interface PendingSend {
  id: string;
  text: string;
  state: "sending" | "sent" | "failed";
  error?: string;
  /** 提交成功后 Gateway 回的 run：用来认出「这条在排队」。 */
  run?: string;
}

/**
 * 对话正文：按轮排下来，末尾是还没确认收到的待发气泡和这段对话派出、还在跑的任务会话。在跑的那一轮自己画过程与
 * Komo 标志（`turn.tsx`）；有 Run 在跑却还没折出那一轮时，末尾先放一个标志。整段只有一个活的加载指示；排队的输入
 * 不再各画一轮「排队中 + 标志」，本页发的在气泡下写一行灰字「排队中」，对不上气泡的合成一行「N 条在排队」（`queue.ts`）。
 * 回复下的悬停工具最后一条常显（没有 Run 在跑时）。
 */
export function Thread({
  view,
  delta,
  pending,
  known,
  kids,
  receipts,
  isHome,
  busy,
  onRetry,
}: {
  view: View;
  delta: Delta | null;
  pending: readonly PendingSend[];
  /** Gateway 给的排队原话（`GET /v1/sessions/{id}/queue`）：对不上本页气泡的排队轮用它画气泡。 */
  known?: readonly KnownQueued[];
  kids: readonly SessionSummary[];
  receipts: readonly RunReceipt[];
  isHome: boolean;
  /** 这段对话此刻有 Run 在跑。停止在输入框（发送键在跑时变成停止）。 */
  busy: boolean;
  onRetry: (id: string) => void;
}) {
  // 最后一条 Komo 的话（一轮的回复或投进来的话）：它下面的工具常显
  const { memoryChanges } = useConversation();
  const { items: all, byRun, workers } = useMemo(() => chatItems(view, receipts), [view, receipts]);
  // 没有东西可画的（唤醒提示、没话要说的一轮、上下文压缩、用户自己改身份说明的记录）先去掉，时间也就不会孤零零地留着
  const items = useMemo(
    () =>
      all.filter((item) =>
        item.kind === "turn" ? hasSomethingToShow(item, byRun.has(item.run) || memoryChanges.has(item.run), isPrompt) : item.kind === "user" ? !isPrompt(item.text) : item.kind !== "note" && !isOwnerEdit(item),
      ),
    [all, byRun, memoryChanges],
  );
  const otherKids = kids.filter((kid) => !kid.task || !workers.has(kid.task));
  const lastSpoken = items.findLast((item) => (item.kind === "turn" && item.answer && !isSilentReply(item.answer.text)) || item.kind === "reply");
  const layout = useMemo(() => liveLayout(view.items.filter((item): item is Turn => item.kind === "turn"), pending, busy, known), [view, pending, busy, known]);
  const times = useMemo(() => timeDividers(items.filter((item) => item.kind !== "turn" || !layout.hiddenRuns.has(item.run))), [items, layout]);
  const empty = !view.items.length && !pending.length && !view.runs.size;
  const now = useNow(otherKids.length > 0);
  const row = (item: (typeof items)[number]) => {
    if (item.kind === "turn") {
      if (layout.hiddenRuns.has(item.run)) return null;
      return <TurnView turn={item} receipts={byRun.get(item.run)} kids={kids} delta={delta} always={item === lastSpoken && !busy} liveMark={item.run === layout.liveRun} />;
    }
    if (item.kind === "user") {
      return <Said text={item.text} at={item.at} className="mt-6 mb-2" />;
    }
    if (item.kind === "reply") {
      const sent = sentMailOf(item.text);
      return sent ? <SentMailLine sent={sent} /> : <ReplyView text={item.text} always={item === lastSpoken && !busy} intervention={item.intervention} item={item} />;
    }
    return null;
  };
  return (
    <>
      {/* 主对话还空着却走到这里，是有事在等你：下面就是那些卡片，不再写空状态 */}
      {empty && !isHome && (
        <div className="mx-auto mt-[30vh] max-w-130 text-center text-read leading-6">
          <p className="mb-1.5">{m.thread_empty()}</p>
          <p className="mb-1.5 text-muted">{m.thread_empty_hint()}</p>
        </div>
      )}
      {items.map((item) => (
        <Fragment key={item.id}>
          {times.has(item.id) && <TimeDivider at={times.get(item.id)!} />}
          {row(item)}
        </Fragment>
      ))}
      {layout.tailMark && <LiveMark />}
      {pending.map((p) => {
        const { attachments, text } = splitAttachments(p.text);
        const queued = layout.queuedPending.has(p.id);
        return (
          <div key={p.id} className="mt-6 mb-2 flex flex-col items-end gap-1">
            <div className={cn("flex w-full flex-col items-end gap-1", p.state !== "failed" && !queued && "opacity-60")}>
              <AttachmentList attachments={attachments} />
              {text.trim() && (
                <div className={cn("bot-width rounded-[22px] user-bubble px-4 py-2.5 text-read leading-6 break-words whitespace-pre-wrap", p.state === "failed" && "outline outline-negative -outline-offset-1")}>
                  {text}
                </div>
              )}
            </div>
            <span role={queued ? "status" : undefined} className="text-small text-muted">
              {p.state === "failed" ? (
                <>
                  {m.send_failed({ message: p.error ?? "" })} ·{" "}
                  <button type="button" className="cursor-pointer font-medium text-text underline underline-offset-3" onClick={() => onRetry(p.id)}>
                    {m.retry()}
                  </button>
                </>
              ) : queued ? (
                m.live_queued()
              ) : (
                m.send_sending()
              )}
            </span>
          </div>
        );
      })}
      {layout.queuedTexts.map((q) => {
        // 刷新后、别的设备发的排队消息：和本页发的一样画成气泡 + 灰字「排队中」
        const { attachments, text } = splitAttachments(q.text);
        return (
          <div key={`queued-${q.run}`} className="mt-6 mb-2 flex flex-col items-end gap-1">
            <AttachmentList attachments={attachments} />
            {text.trim() && (
              <div className="bot-width rounded-[22px] user-bubble px-4 py-2.5 text-read leading-6 break-words whitespace-pre-wrap">{text}</div>
            )}
            {!!q.images && !attachments.length && <span className="text-small text-muted">{m.thread_queued_images({ count: q.images })}</span>}
            <span role="status" className="text-small text-muted">
              {m.live_queued()}
            </span>
          </div>
        );
      })}
      {layout.unknownQueued > 0 && (
        <p role="status" className="mt-2 mb-2 text-right text-small text-muted">
          {layout.queuedPending.size + layout.queuedTexts.length > 0 ? m.thread_queued_more({ count: layout.unknownQueued }) : m.thread_queued_count({ count: layout.unknownQueued })}
        </p>
      )}
      {otherKids.map((kid) => (
        <Link
          key={kid.session}
          to="/sessions/$sessionId"
          params={{ sessionId: kid.session }}
          className="group/kid mt-1 mb-2 flex items-center gap-2.5 text-read leading-6 text-muted"
        >
          <Spinner />
          <span className="text-text group-hover/kid:underline group-hover/kid:underline-offset-3">{sessionTitle(kid)}</span>
          <span className="tabular-nums">{formatElapsed(kid.created_at, now)}</span>
          <Icon name="right" />
        </Link>
      ))}
    </>
  );
}

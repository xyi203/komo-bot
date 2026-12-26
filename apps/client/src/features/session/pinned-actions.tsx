import { useActivity } from "@komo/api";
import type { ActivityAttention } from "@komo/protocol";
import { IssueActions } from "@/features/activity/issue-actions";
import { AskCard } from "@/features/items/ask-card";
import { m } from "@/paraglide/messages.js";

/** 「等你」的一条是哪段对话的：提问看是谁问的，停住的运行看停在哪。建议不归某一段。 */
const sessionOf = (item: ActivityAttention) => (item.kind === "ask" ? item.ask.question.session : item.kind === "intervention" ? item.intervention.session : undefined);

/**
 * 这段对话在等你点的事，固定在输入框上方：它在事项里问你的问题、停住等你定的运行。没有就不画。
 * 主对话不用它：那里的问题已经在正文末尾（pending-cards.tsx）。
 */
export function PinnedActions({ session }: { session: string }) {
  const waiting = (useActivity(undefined, 1).data?.attention ?? []).filter((item) => sessionOf(item) === session);
  if (!waiting.length) return null;
  return (
    <section aria-label={m.activity_attention()} className="max-h-[45%] shrink-0 overflow-y-auto px-8 pb-3 max-[600px]:px-3">
      <div className="mx-auto flex max-w-180 flex-col gap-3">
        {waiting.map((item) =>
          item.kind === "ask" ? (
            <AskCard key={`${item.ask.matter}:${item.ask.question.id}`} matter={item.ask.matter} question={item.ask.question} />
          ) : item.kind === "intervention" ? (
            <div key={item.intervention.handle} className="rounded-card bg-card px-5 py-4 shadow-lift">
              <p className="m-0 text-read leading-6 font-medium [overflow-wrap:anywhere]">{item.intervention.question}</p>
              <IssueActions key={item.intervention.handle} item={item.intervention} />
            </div>
          ) : null,
        )}
      </div>
    </section>
  );
}

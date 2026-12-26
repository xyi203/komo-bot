import { useActivity } from "@komo/api";
import { attentionSession } from "@/features/activity/board";
import { IssueActions } from "@/features/activity/issue-actions";
import { AskCard } from "@/features/items/ask-card";
import { m } from "@/paraglide/messages.js";

/**
 * 这段对话在等你点的事，固定在输入框上方：它在事项里问你的问题、停住等你定的运行。没有就不画。
 * 主对话不用它：那里的问题已经在正文末尾（pending-cards.tsx）。
 */
export function PinnedActions({ session }: { session: string }) {
  const waiting = (useActivity(undefined, 1).data?.attention ?? []).filter((item) => item.kind !== "suggestion" && attentionSession(item) === session);
  if (!waiting.length) return null;
  return (
    <section aria-label={m.activity_attention()} className="max-h-[45%] shrink-0 overflow-y-auto px-8 pb-3 max-[600px]:px-3">
      <div className="mx-auto flex max-w-180 flex-col gap-3">
        {waiting.map((item) =>
          item.kind === "ask" ? (
            <div key={`${item.ask.matter}:${item.ask.question.id}`} className="rounded-card bg-card px-5 py-4 shadow-lift">
              <AskCard matter={item.ask.matter} question={item.ask.question} />
            </div>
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

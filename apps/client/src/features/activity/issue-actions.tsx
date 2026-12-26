import { answerIntervention, keys, uuid } from "@komo/api";
import type { InterventionSummary, InterventionVerdict } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

const LABEL: Record<InterventionVerdict, () => string> = {
  abandon: () => m.verdict_abandon(),
  resolve: () => m.verdict_resolve(),
  satisfied: () => m.verdict_satisfied(),
  not_performed: () => m.verdict_not_performed(),
};

/** `here`：停住的就是这段对话，不用再给去那段对话的链接。 */
export function IssueCard({ item, here = false }: { item: InterventionSummary; here?: boolean }) {
  return (
    <article className="rounded-[16px] bg-card px-5 py-4 shadow-lift">
      <p className="m-0 text-body font-semibold text-text [overflow-wrap:anywhere]">{item.question}</p>
      {!here && (
        <Link to="/sessions/$sessionId" params={{ sessionId: item.session }} className="mt-1.5 inline-block text-small text-muted underline-offset-3 hover:text-text hover:underline">
          {m.issue_details()}
        </Link>
      )}
      <IssueActions key={item.handle} item={item} />
    </article>
  );
}

export function IssueActions({ item }: { item: InterventionSummary }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [sure, setSure] = useState(false);
  const acknowledge = item.kind === "blocked" && item.verdicts.length === 1 && item.verdicts[0] === "abandon";
  const answer = async (verdict: InterventionVerdict) => {
    // 终态故障只有 abandon（知晓），仍可重试的任务放弃前要确认。
    if (busy) return;
    if (verdict === "abandon" && !acknowledge && !sure) {
      setSure(true);
      return;
    }
    setBusy(true);
    try {
      const done = await answerIntervention(item.handle, { verdict, request_key: `web:intervention:${item.handle}:${uuid()}` });
      if (done.note) showToast(done.note);
    } catch (error) {
      showToast(m.verdict_error({ message: errorText(error) }));
    } finally {
      setSure(false);
      await Promise.all([keys.interventions, keys.bots, keys.matters, keys.sessions.all, keys.activity, keys.workers].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
      setBusy(false);
    }
  };
  const primaryVerdict = item.verdicts[0] && item.verdicts[0] !== "abandon" ? item.verdicts[0] : undefined;
  const secondary = primaryVerdict ? item.verdicts.slice(1) : item.verdicts;
  return (
    <footer className={cn("mt-4 flex flex-wrap items-center gap-2", primaryVerdict && secondary.length > 0 ? "justify-between" : primaryVerdict || secondary.length === 1 ? "justify-end" : "justify-between")}>
      {secondary.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          {secondary.map((verdict) => (
            <button
              key={verdict}
              type="button"
              disabled={busy}
              onClick={() => void answer(verdict)}
              className={cn(
                "h-8 cursor-pointer rounded-full bg-card px-3.5 text-label font-medium text-text shadow-ring transition-[background-color,transform] hover:bg-hover-on-white active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-50 narrow:min-h-11",
                verdict === "abandon" && sure && "text-negative shadow-[0_0_0_1px_var(--color-negative-ring)] hover:bg-negative-pale",
              )}
            >
              {acknowledge ? m.issue_acknowledge() : verdict === "abandon" && sure ? m.verdict_abandon_sure() : LABEL[verdict]()}
            </button>
          ))}
        </div>
      )}
      {primaryVerdict && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void answer(primaryVerdict)}
          className="h-8 cursor-pointer rounded-full bg-primary px-4 text-label font-medium text-on-primary transition-[background-color,transform] hover:bg-primary-hover active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-50 narrow:min-h-11"
        >
          {LABEL[primaryVerdict]()}
        </button>
      )}
    </footer>
  );
}

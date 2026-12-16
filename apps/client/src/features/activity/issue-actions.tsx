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

export function IssueCard({ item, onFollow }: { item: InterventionSummary; onFollow?: () => void }) {
  return (
    <section className="rounded-card bg-raised px-4 py-3 shadow-ring">
      <Link to="/sessions/$sessionId" params={{ sessionId: item.session }} className="text-label text-muted underline-offset-2 hover:underline" onClick={onFollow}>
        {m.issue_details()}
      </Link>
      <p className="mt-1 text-read leading-6 font-medium [overflow-wrap:anywhere]">{item.question}</p>
      <IssueActions key={item.handle} item={item} />
    </section>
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
  return (
    <div className="mt-3 flex flex-wrap gap-2">
      {item.verdicts.map((verdict, i) => (
        <button
          key={verdict}
          type="button"
          disabled={busy}
          onClick={() => void answer(verdict)}
          className={cn(
            "min-h-9 narrow:min-h-11 cursor-pointer rounded-full px-3 text-label transition-colors disabled:cursor-not-allowed disabled:opacity-50",
            i === 0 && verdict !== "abandon" ? "bg-primary text-white hover:bg-primary-hover" : "shadow-ring hover:bg-hover-on-white",
            verdict === "abandon" && sure && "text-negative shadow-[0_0_0_1px_var(--color-negative-ring)]",
          )}
        >
          {acknowledge ? m.issue_acknowledge() : verdict === "abandon" && sure ? m.verdict_abandon_sure() : LABEL[verdict]()}
        </button>
      ))}
    </div>
  );
}

import { answerMatter, keys, uuid } from "@komo/api";
import type { MatterNote } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { serverText } from "./model";
import { FormError, Input } from "./parts";

/**
 * 一个等你答复的问题（docs/lean.md §7.3）：一行问题，选项是按钮，推荐项有标记，也可以另写一句话。
 * 点选就答复，答复会唤醒提问的会话。
 */
export function AskCard({ matter, question }: { matter: string; question: MatterNote }) {
  const queryClient = useQueryClient();
  const hint = useId();
  const [custom, setCustom] = useState(!question.options?.length);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [text, setText] = useState("");

  const send = async (answer: string) => {
    if (busy) return;
    setBusy(true);
    setFail("");
    try {
      const { note } = await answerMatter(matter, { question: question.id, answer, request_key: `web:matter-answer:${matter}:${question.id}:${uuid()}` });
      showToast(m.ask_saved({ answer: note.body }), 3000);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.matters }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.activity }),
      ]);
    } catch (error) {
      setFail(m.goal_ask_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (text.trim()) void send(text.trim());
  };

  return (
    <section aria-label={question.body} aria-busy={busy} className="rounded-card bg-raised px-4 py-3 shadow-ring">
      <p className="m-0 text-read leading-6 font-medium [overflow-wrap:anywhere]">{question.body}</p>
      {!!question.options?.length && (
        <>
          <p id={hint} className="mt-1 text-label text-muted">{m.ask_instant()}</p>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            {question.options.map((option) => (
              <Button key={option} aria-describedby={hint} className="h-auto min-h-9 max-w-full py-2 whitespace-normal narrow:min-h-11" disabled={busy} onClick={() => void send(option)}>
                <span className="[overflow-wrap:anywhere]">{option}</span>
                {question.recommend === option && <span className="shrink-0 rounded-full bg-raised px-1.5 text-small text-muted">{m.goal_ask_recommended()}</span>}
              </Button>
            ))}
            <button type="button" aria-expanded={custom} disabled={busy} className="min-h-9 cursor-pointer px-2 text-label text-muted hover:text-text narrow:min-h-11" onClick={() => setCustom(!custom)}>
              {custom ? m.bg_hide() : m.ask_custom()}
            </button>
          </div>
        </>
      )}
      {custom && (
        <form onSubmit={submit} className="mt-3 flex gap-2">
          <Input aria-label={m.ask_custom()} disabled={busy} className="min-w-0 flex-1 narrow:h-11 narrow:text-[16px]" value={text} maxLength={500} placeholder={m.goal_ask_other()} onChange={(event) => setText(event.target.value)} />
          <Button className="narrow:h-11" type="submit" disabled={busy || !text.trim()}>
            {m.goal_ask_send()}
          </Button>
        </form>
      )}
      <div role="status" className="text-label text-muted">{busy && m.goal_ask_busy()}</div>
      <div role="alert">{fail && <FormError>{fail}</FormError>}</div>
    </section>
  );
}

import { answerMatter, keys, uuid } from "@komo/api";
import type { ItemNote } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { serverText } from "./model";
import { FormError, Input } from "./parts";

/**
 * 第二档动作卡（Duet 图 3 风格）：轻灰圆角问句块 + 无框纯白细边快捷胶囊行。
 * 点选就答复，答复会唤醒提问的会话。
 */
export function AskCard({ matter, question }: { matter: string; question: ItemNote }) {
  const queryClient = useQueryClient();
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
    <section aria-label={question.body} aria-busy={busy} className="min-w-0">
      <div className="rounded-[16px] bg-raised/75 px-4 py-3 text-read leading-6 text-text [overflow-wrap:anywhere]">
        {question.body}
      </div>
      {!!question.options?.length && (
        <div className="mt-2.5 flex flex-wrap items-center gap-2">
          {question.options.map((option) => {
            const recommended = question.recommend === option;
            return (
              <button
                key={option}
                type="button"
                disabled={busy}
                title={recommended ? m.goal_ask_recommended() : undefined}
                onClick={() => void send(option)}
                className={cn(
                  "inline-flex max-w-full cursor-pointer items-center gap-1.5 rounded-full bg-surface px-3.5 py-1.5 text-label font-medium text-text shadow-ring transition-[background-color,transform] hover:bg-hover-on-white active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-50 narrow:min-h-11",
                  recommended && "shadow-[0_0_0_1px_rgb(0_0_0/0.16)]",
                )}
              >
                {recommended && <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full bg-text" />}
                <span className="[overflow-wrap:anywhere]">{option}</span>
                {recommended && <span className="sr-only">{m.goal_ask_recommended()}</span>}
              </button>
            );
          })}
          <button
            type="button"
            aria-expanded={custom}
            disabled={busy}
            className="inline-flex cursor-pointer items-center rounded-full px-3 py-1.5 text-label text-muted transition-colors hover:bg-hover-on-white hover:text-text disabled:cursor-not-allowed disabled:opacity-50 narrow:min-h-11"
            onClick={() => setCustom(!custom)}
          >
            {custom ? m.bg_hide() : m.ask_custom()}
          </button>
        </div>
      )}
      {custom && (
        <form onSubmit={submit} className="mt-2.5 flex gap-2">
          <Input aria-label={m.ask_custom()} disabled={busy} className="min-w-0 flex-1 rounded-full px-3.5 narrow:h-11 narrow:text-[16px]" value={text} maxLength={500} placeholder={m.goal_ask_other()} onChange={(event) => setText(event.target.value)} />
          <Button className="narrow:h-11" type="submit" disabled={busy || !text.trim()}>
            {m.goal_ask_send()}
          </Button>
        </form>
      )}
      {busy && <div role="status" className="mt-2 text-label text-muted">{m.goal_ask_busy()}</div>}
      {fail && <div role="alert" className="mt-2"><FormError>{fail}</FormError></div>}
    </section>
  );
}

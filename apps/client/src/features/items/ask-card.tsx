import { answerMatter, keys, SECRET_DECLINED, SECRET_SAVED, uuid } from "@komo/api";
import type { ItemNote } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { serverText } from "./model";
import { FormError, Input } from "./parts";
import { SecretForm } from "./secret-form";

/**
 * bot 问你的一句：和它说的话同样的气泡，问句加粗，选项一行一个，前面标 A、B、C、D。点选就答复，答复会唤醒提问的会话。要的是密钥时换成填写的一格。
 * `typed`：输入框正在答这一条，自己写的话直接在那里发；否则输入框的话到不了提问的会话，卡片里留「自己填写」。
 */
export function AskCard({ matter, question, typed }: { matter: string; question: ItemNote; typed?: boolean }) {
  const queryClient = useQueryClient();
  const [custom, setCustom] = useState(!question.options?.length && !question.secret);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [text, setText] = useState("");

  const send = async (answer: string) => {
    if (busy) return;
    setBusy(true);
    setFail("");
    try {
      const { note } = await answerMatter(matter, { question: question.id, answer, request_key: `web:matter-answer:${matter}:${question.id}:${uuid()}` });
      const said = answer === SECRET_SAVED ? m.vault_card_saved() : answer === SECRET_DECLINED ? m.vault_card_decline() : note.body;
      showToast(m.ask_saved({ answer: said }), 3000);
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

  const row = "flex w-full cursor-pointer items-center gap-3 rounded-control px-1.5 py-1.5 text-left text-read leading-6 transition-colors hover:bg-hover-on-white disabled:cursor-not-allowed disabled:opacity-50 narrow:min-h-11";
  const box = "grid size-7 shrink-0 place-items-center rounded-control bg-raised text-label text-muted shadow-ring";
  return (
    <section aria-label={question.body} aria-busy={busy} className="min-w-0 rounded-[22px] bot-bubble px-4 py-3.5">
      <p className="m-0 text-read leading-6 font-semibold text-text [overflow-wrap:anywhere]">{question.body}</p>
      {!!question.options?.length && (
        <div className="-mx-1.5 mt-3.5 flex flex-col gap-0.5">
          {question.options.map((option, i) => (
            <button key={option} type="button" disabled={busy} onClick={() => void send(option)} className={cn(row, "text-text")}>
              <span aria-hidden="true" className={box}>{String.fromCharCode(65 + i)}</span>
              <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{option}</span>
              {question.recommend === option && <span className="shrink-0 text-small text-muted">{m.goal_ask_recommended()}</span>}
            </button>
          ))}
          {!typed && (
            <button type="button" aria-expanded={custom} disabled={busy} className={cn(row, "text-muted hover:text-text")} onClick={() => setCustom(!custom)}>
              <span aria-hidden="true" className={box}><Icon name="edit" className="size-3.5" /></span>
              {custom ? m.bg_hide() : m.ask_custom()}
            </button>
          )}
        </div>
      )}
      {question.secret && <SecretForm name={question.secret} busy={busy} onAnswer={send} />}
      {!typed && custom && (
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

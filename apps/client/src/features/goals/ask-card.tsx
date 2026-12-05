import { answerMatter, keys, uuid } from "@komo/api";
import type { MatterNote } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages.js";
import { serverText } from "./model";
import { FormError, Input } from "./parts";

/**
 * 一个等你答复的问题（docs/lean.md §7.3）：一行问题，选项是按钮，推荐项高亮，也可以另写一句话。
 * 点选就答复，答复会唤醒提问的会话。
 */
export function AskCard({ matter, question }: { matter: string; question: MatterNote }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [text, setText] = useState("");

  const send = async (answer: string) => {
    setBusy(true);
    setFail("");
    try {
      await answerMatter(matter, { question: question.id, answer, request_key: `web:matter-answer:${matter}:${question.id}:${uuid()}` });
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.matters }), queryClient.invalidateQueries({ queryKey: keys.chats })]);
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
    <div className="rounded-control bg-raised px-3.5 py-3 shadow-ring">
      <p className="m-0 text-read leading-6 [overflow-wrap:anywhere]">{question.body}</p>
      <div className="mt-3 flex flex-wrap gap-2">
        {(question.options ?? []).map((option) => {
          const recommended = question.recommend === option;
          return (
            <Button key={option} variant={recommended ? "primary" : "default"} disabled={busy} onClick={() => void send(option)}>
              {option}
              {recommended && <span className="ml-1.5 text-small opacity-80">{m.goal_ask_recommended()}</span>}
            </Button>
          );
        })}
      </div>
      <form onSubmit={submit} className="mt-3 flex gap-2">
        <Input value={text} maxLength={500} placeholder={m.goal_ask_other()} onChange={(event) => setText(event.target.value)} />
        <Button type="submit" disabled={busy || !text.trim()}>
          {busy ? m.goal_ask_busy() : m.goal_ask_send()}
        </Button>
      </form>
      {fail && <FormError>{fail}</FormError>}
    </div>
  );
}

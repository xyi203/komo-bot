import { answerMatter, cancelRun, keys, submitRun, uuid } from "@komo/api";
import type { ItemAnswerRequest, ItemAsk, SubmitRunRequest, WireEvent } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "@/lib/errors";
import type { PendingSend } from "@/features/conversation/thread";
import { countSent } from "./sent-count";

/** 服务端 `MAX_ANSWER_CHARS`：再长的话当普通消息发。 */
const MAX_ANSWER_CHARS = 500;

type Outgoing = { run: SubmitRunRequest } | { matter: string; answer: ItemAnswerRequest };

/** 这次发送选的模型与 effort（不给就用 Gateway 的默认）。 */
export interface SendOptions {
  model?: string;
  effort?: string;
  /** 文字里拼了附件说明：这样的话不能当提问的答复。 */
  attached?: boolean;
}

/**
 * 发送、重试与停止。发送先显示一个淡色的待发气泡（`pending`），事件流里那句话出现后它就撤掉；失败标红并给重试，
 * 同一请求键重发（Gateway 按键去重，重试沿用第一次的模型与 effort）。有 Run 在跑时发送是插话（`interject`）。
 * 给了 `answering`（调用方保证此刻没有 Run 在跑）时，不带附件、不超长的话是它的答复，走事项的答复接口。
 */
export function useSend(sessionId: string, events: readonly WireEvent[] | undefined, runs: ReadonlyMap<string, unknown>, answering?: ItemAsk) {
  const queryClient = useQueryClient();
  const [pending, setPending] = useState<(PendingSend & { baseline: number })[]>([]);
  const bodies = useRef(new Map<string, Outgoing>());
  // 已经从输入框答过的提问：清单还没刷新时，下一句按普通消息发
  const answered = useRef(new Set<string>());
  const latestEvents = useRef(events);
  latestEvents.current = events;

  // 话在事件流里出现了（比发送时多了一条同样的）：待发气泡撤掉
  useEffect(() => {
    setPending((previous) => {
      const next = previous.filter((p) => countSent(events, p.text) <= p.baseline);
      return next.length === previous.length ? previous : next;
    });
  }, [events]);

  const submit = useCallback(
    async (id: string, out: Outgoing) => {
      const patch = (change: Partial<PendingSend>) => setPending((all) => all.map((p) => (p.id === id ? { ...p, ...change } : p)));
      try {
        if ("run" in out) {
          const accepted = await submitRun(sessionId, out.run);
          patch({ state: "sent", run: accepted.run });
          return;
        }
        await answerMatter(out.matter, out.answer);
        patch({ state: "sent" });
        for (const queryKey of [keys.matters, keys.bots, keys.activity]) void queryClient.invalidateQueries({ queryKey });
      } catch (error) {
        if (!("run" in out)) answered.current.delete(`${out.matter}:${out.answer.question}`);
        patch({ state: "failed", error: errorText(error) });
      }
    },
    [sessionId, queryClient],
  );

  const busy = runs.size > 0;
  const send = useCallback(
    (text: string, options: SendOptions = {}) => {
      if (!text.trim()) return;
      const id = uuid();
      const asked = answering && `${answering.matter}:${answering.question.id}`;
      const asAnswer = !!asked && !answered.current.has(asked) && !options.attached && [...text.trim()].length <= MAX_ANSWER_CHARS;
      let out: Outgoing;
      if (asAnswer) {
        answered.current.add(asked);
        const { matter, question } = answering!;
        out = { matter, answer: { question: question.id, answer: text.trim(), request_key: `web:matter-answer:${matter}:${question.id}:${id}` } };
      } else {
        out = {
          run: {
            request_key: `web:${sessionId}:${id}`,
            text,
            ...(options.model ? { model: options.model } : {}),
            ...(options.effort ? { effort: options.effort } : {}),
            ...(busy ? { interject: true } : {}),
          },
        };
      }
      bodies.current.set(id, out);
      setPending((all) => [...all, { id, text, state: "sending", baseline: countSent(latestEvents.current, text) }]);
      void submit(id, out);
    },
    [busy, sessionId, submit, answering],
  );

  const retry = useCallback(
    (id: string) => {
      const out = bodies.current.get(id);
      if (!out) return;
      if (!("run" in out)) answered.current.add(`${out.matter}:${out.answer.question}`);
      setPending((all) => all.map((p) => (p.id === id ? { ...p, state: "sending" } : p)));
      void submit(id, out);
    },
    [submit],
  );

  const stop = useCallback(() => {
    void Promise.allSettled([...runs.keys()].map((run) => cancelRun(run)));
  }, [runs]);

  return { pending, send, retry, stop };
}

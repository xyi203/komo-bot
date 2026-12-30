import type { WireEvent } from "@komo/protocol";
import { answeredQuestion } from "@/features/conversation/events";

/** 事件流里这句话出现了几次。从输入框答提问的话，回来时是唤醒正文里的「答：」那一段。 */
export function countSent(events: readonly WireEvent[] | undefined, text: string): number {
  const wanted = text.trim();
  return (events ?? []).filter((e) => {
    if (e.type !== "message.user") return false;
    const said = (e.data as { text?: string } | undefined)?.text ?? "";
    return said.trim() === wanted || answeredQuestion(said)?.answer.trim() === wanted;
  }).length;
}

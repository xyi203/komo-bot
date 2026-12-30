import { isSilentReply } from "../../lib/silent-reply.ts";
import type { Item, Turn } from "./model";

/** 给模型看的唤醒提示，不是谁说的话；用户对提问的答复也走唤醒，那是要画的。 */
export type IsPrompt = (text: string) => boolean;

/** 用户在对话之外改了身份说明的记录：留给 bot 看，对话里不画。 */
export const isOwnerEdit = (item: Item): boolean => item.kind === "reply" && item.receipt?.type === "soul";

/**
 * 这一轮在对话里有没有东西可画。定时、监听、任务交回把 bot 叫醒、它又没什么要说的（NO_REPLY，或只有思考和工具调用）时整轮不出现；
 * 失败和取消总要写出来，用户说过话的也总在。
 */
export function hasSomethingToShow(turn: Turn, extras: boolean, isPrompt: IsPrompt): boolean {
  if (turn.status !== "done" || extras) return true;
  if (turn.users.some((user) => !isPrompt(user.text))) return true;
  const answer = turn.answer?.text.trim() ?? "";
  if (answer && isSilentReply(answer)) return false;
  return !!answer || turn.process.some((step) => (step.kind === "text" && !!step.text.trim()) || (step.kind === "steer" && !isPrompt(step.text)));
}

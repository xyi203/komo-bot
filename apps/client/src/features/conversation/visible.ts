import { isSilentReply } from "../../lib/silent-reply.ts";
import type { Item, Turn } from "./model";

/** 给模型看的唤醒提示，不是谁说的话；用户对提问的答复也走唤醒，那是要画的。 */
export type IsPrompt = (text: string) => boolean;

/**
 * 只留给 bot 看、对话里不画的投递：改身份说明与整理记忆的记录，以及整理记忆那次运行提的卡。
 * 按种类认而不只按来源：整理记忆连续失败被停掉的那句没有种类，要让用户看到。
 */
export function isForBotOnly(item: Item): boolean {
  if (item.kind !== "reply") return false;
  const type = item.receipt?.type;
  if (type === "soul" || type === "tidy_up") return true;
  return item.from?.builtin === "tidy_up" && (item.reply === "card" || item.reply === "receipt");
}

/**
 * 这一轮在对话里有没有东西可画。定时、监听、任务交回把 bot 叫醒、它又没什么要说的（NO_REPLY，或只有思考和工具调用）时整轮不出现；
 * 失败和取消总要写出来，用户说过话的也总在。
 */
export function hasSomethingToShow(turn: Turn, isPrompt: IsPrompt): boolean {
  if (turn.status !== "done") return true;
  if (turn.users.some((user) => !isPrompt(user.text))) return true;
  const answer = turn.answer?.text.trim() ?? "";
  if (answer && isSilentReply(answer)) return false;
  return !!answer || turn.process.some((step) => (step.kind === "text" && !!step.text.trim()) || (step.kind === "steer" && !isPrompt(step.text)));
}

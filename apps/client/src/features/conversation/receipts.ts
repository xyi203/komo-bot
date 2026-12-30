import { answeredQuestion, workerReport } from "./events.ts";
import type { Item, View } from "./model";

/**
 * 对话正文看到的各项：任务交回的原文是写给 bot 的，那条「用户的话」不画，留 bot 的回答。
 * 执行记录仍能看到原始轮次。
 */
export function chatItems(view: View): Item[] {
  let reported: string | undefined;
  return view.items.map((item) => {
    const previous = reported;
    reported = undefined;
    if (item.kind !== "turn") return item;
    const first = item.users[0]?.text ?? "";
    if (workerReport(first)) {
      if (item.status === "done") reported = item.answer?.text;
      return { ...item, users: item.users.slice(1) };
    }
    // 紧接着的答复唤醒有时把交回那轮的话原样再说一遍
    if (previous && answeredQuestion(first) && item.answer?.text === previous) return { ...item, answer: null };
    return item;
  });
}

import type { RunReceipt } from "@komo/protocol";
import { answeredQuestion, workerReport } from "./events";
import type { Item, View } from "./model";

export type ChatReceipt = RunReceipt & { result?: string };

/** 只在对话正文合并交回，执行记录仍能看到原始轮次。发起轮还未加载时保留交回轮。 */
export function chatItems(view: View, receipts: readonly RunReceipt[]) {
  const byRun = new Map<string, ChatReceipt[]>();
  const workers = new Map<string, ChatReceipt>();
  for (const receipt of receipts) {
    if (!view.turns.has(receipt.run)) continue;
    const row = { ...receipt };
    const rows = byRun.get(row.run) ?? [];
    rows.push(row);
    byRun.set(row.run, rows);
    if (row.task) workers.set(row.task.handle, row);
  }

  let lastResult: string | undefined;
  const items: Item[] = [];
  for (const item of view.items) {
    const previous = lastResult;
    lastResult = undefined;
    if (item.kind !== "turn") {
      items.push(item);
      continue;
    }
    const first = item.users[0]?.text ?? "";
    const report = workerReport(first);
    const receipt = report && workers.get(report.handle);
    if (receipt && !receipt.result && item.users.length === 1 && item.status === "done" && item.answer && !item.process.some((p) => p.kind === "steer")) {
      receipt.result = item.answer.text;
      lastResult = receipt.result;
      items.push({ ...item, users: [], answer: null });
    } else if (report) {
      items.push({ ...item, users: item.users.slice(1) });
    } else if (previous && answeredQuestion(first) && item.answer?.text === previous) {
      items.push({ ...item, answer: null });
    } else {
      items.push(item);
    }
  }
  return { items, byRun, workers };
}

import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotMessage } from "./bubble";
import type { Turn } from "./model";
import { segments } from "./process";
import { Said } from "./said";

/**
 * 一轮中间说的话：bot 边做边说的几句，和用户在跑时插进来的话，按时间顺序排在回复上面。
 * 思考、工具调用不进对话（Grok Bot 的做法），要看去执行记录（`features/process/`）。
 */
export function InlineProcess({ turn }: { turn: Turn }) {
  return segments(turn.process).map((part) =>
    part.kind === "text" ? (
      <BotMessage key={part.id} message={{ event: part.id, text: part.text, run: turn.run }} className="process-in mt-3" />
    ) : part.kind === "steer" ? (
      <Said key={part.id} text={part.text} at={part.at} event={part.id} run={turn.run} className="process-in mt-4" />
    ) : null,
  );
}

/** 一轮在跑时末尾的一行「正在处理」；回复流出来以后只留给读屏。 */
export function LiveMark({ working = true }: { working?: boolean }) {
  return (
    <div role="status" className={cn(working ? "mt-3 flex min-h-7 items-center text-label" : "sr-only")}>
      <span className={cn(working && "text-shimmer")}>{m.live_working()}</span>
    </div>
  );
}

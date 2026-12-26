import { Markdown } from "@/components/markdown";
import { formatWhen } from "@/features/items/model";
import { cn } from "@/lib/utils";

/** bot 说的一段话：靠左的气泡。宽度跟着内容，最宽留出右边一截，和靠右的用户气泡错开。 */
export function BotBubble({ text, className, streaming = false }: { text: string; className?: string; streaming?: boolean }) {
  return (
    <div className={cn("bot-width w-fit rounded-[22px] bg-card px-4 py-2.5 shadow-ring", className)}>
      <Markdown text={text} className={streaming ? "streaming" : undefined} />
    </div>
  );
}

/** 居中的时间：隔了一阵才又说话时出现（`time-gap.ts`），消息上不再各写一个。 */
export function TimeDivider({ at }: { at: string }) {
  return (
    <time dateTime={at} className="mt-7 mb-4 block text-center text-label text-muted tabular-nums">
      {formatWhen(at)}
    </time>
  );
}

import { Markdown } from "@/components/markdown";
import { formatWhen } from "@/features/items/model";
import { cn } from "@/lib/utils";
import type { ComponentProps } from "react";
import { MessagePress, pressable, usePress } from "./message-press";
import { MessageTools, ReactionPills, useReactions, type Message } from "./message-tools";

const bubbleClass = "bot-width rounded-[22px] bot-bubble px-4 py-2.5";

/** bot 说的一段话：靠左的气泡。宽度跟着内容，最宽留出右边一截，和靠右的用户气泡错开。 */
export function BotBubble({ text, className, streaming = false, children, ...rest }: { text: string; streaming?: boolean } & ComponentProps<"div">) {
  return (
    <div className={cn("group/bubble relative w-fit", bubbleClass, className)} {...rest}>
      <Markdown text={text} className={streaming ? "streaming" : undefined} />
      {children}
    </div>
  );
}

/** bot 说完了的一条：气泡、旁边的工具（手机上是长按）、点着的表情。`shown` 是气泡里画的字，和消息原文不一样时给。 */
export function BotMessage({ message, shown, className }: { message: Message; shown?: string; className?: string }) {
  const reactions = useReactions(message);
  const press = usePress();
  const text = shown ?? message.text;
  return (
    <>
      <BotBubble text={text} className={cn(pressable, className)} {...press.handlers}>
        <MessageTools message={message} reactions={reactions} />
      </BotBubble>
      <MessagePress message={message} reactions={reactions} press={press} className={bubbleClass}>
        <Markdown text={text} />
      </MessagePress>
      <ReactionPills reactions={reactions} className="ml-2" />
    </>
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

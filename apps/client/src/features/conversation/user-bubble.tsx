import { formatStamp } from "@/lib/format";
import { cn } from "@/lib/utils";
import { AttachmentList, splitAttachments } from "./attachments";
import { MessagePress, pressable, usePress } from "./message-press";
import { MessageTools, ReactionPills, useReactions } from "./message-tools";
import { splitQuote } from "./quote";

const bubbleClass = "bot-width rounded-[22px] user-bubble px-4 py-2.5 text-read leading-6 break-words whitespace-pre-wrap";

/** 用户气泡里的字：回复某一句时，上面一段淡的是引用。 */
export function UserWords({ text }: { text: string }) {
  const { quote, text: words } = splitQuote(text);
  return (
    <>
      {quote && <span className="mb-1 line-clamp-2 border-l-2 border-current pl-2 text-label opacity-75">{quote}</span>}
      {words}
    </>
  );
}

/** 用户的话：靠右的气泡。时间写在居中的那一行（bubble.tsx 的 `TimeDivider`），这里悬停看准确的；电脑上工具在气泡左边，手机上长按。 */
export function UserBubble({ text, at, event, run }: { text: string; at?: string; event: string; run?: string }) {
  const { attachments, text: words } = splitAttachments(text);
  const message = { event, text: splitQuote(words).text, mine: true, run };
  const reactions = useReactions(message);
  const press = usePress();
  return (
    <div className="flex flex-col items-end gap-1">
      <AttachmentList attachments={attachments} />
      <div className="flex w-full items-center justify-end gap-1">
        {words.trim() && (
          <div title={at ? formatStamp(at) : undefined} className={cn("group/bubble relative", bubbleClass, pressable)} {...press.handlers}>
            <UserWords text={words} />
            <MessageTools message={message} reactions={reactions} />
          </div>
        )}
      </div>
      <ReactionPills reactions={reactions} className="mt-0 mr-2" />
      <MessagePress message={message} reactions={reactions} press={press} className={bubbleClass}>
        <UserWords text={words} />
      </MessagePress>
    </div>
  );
}

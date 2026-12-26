import { CopyButton } from "@/components/copy-button";
import { formatStamp } from "@/lib/format";
import { AttachmentList, splitAttachments } from "./attachments";

/** 用户的话：靠右的气泡。时间写在居中的那一行（bubble.tsx 的 `TimeDivider`），这里悬停看准确的；复制在气泡左边，悬停才出来。 */
export function UserBubble({ text, at }: { text: string; at?: string }) {
  const { attachments, text: words } = splitAttachments(text);
  return (
    <div className="group/user flex flex-col items-end gap-1">
      <AttachmentList attachments={attachments} />
      <div className="flex w-full items-center justify-end gap-1">
        {/* 复制的是用户写的话；只有附件时复制整段（含存放路径） */}
        <CopyButton text={words.trim() ? words : text} className="shrink-0 text-faint opacity-0 transition-opacity group-hover/user:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:hidden" />
        {words.trim() && (
          <div title={at ? formatStamp(at) : undefined} className="bot-width rounded-[22px] bg-bubble px-4 py-2.5 text-read text-on-bubble leading-6 break-words whitespace-pre-wrap">
            {words}
          </div>
        )}
      </div>
    </div>
  );
}

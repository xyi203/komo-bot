import { CopyButton } from "@/components/copy-button";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 回复下面的复制。平时隐藏，悬停或键盘聚焦这条回复时出现（由外层的 `group/msg` 驱动）；`always` 是最后一条回复，常显。
 * 没有悬停的设备一直显示。
 */
export function ReplyTools({ text, always }: { text: string; always: boolean }) {
  return (
    <div
      className={cn(
        "mt-0.5 -ml-1.5 flex h-6 items-center text-faint",
        !always && "[@media(hover:hover)]:opacity-0 [@media(hover:hover)]:transition-opacity group-hover/msg:opacity-100 focus-within:opacity-100",
      )}
    >
      <CopyButton text={text} label={m.copy_answer()} className="size-6" />
    </div>
  );
}

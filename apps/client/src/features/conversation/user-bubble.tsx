import { useState } from "react";
import { CopyButton } from "@/components/copy-button";
import { Icon } from "@/components/icon";
import { formatStamp } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { AttachmentList, splitAttachments } from "./attachments";

/**
 * 唤醒 / 定时巡检这类不是用户写的长提示：平时是一行胶囊小卡（首行文字 + 箭头），点开在下面看全文，再点收起。
 * 只有一行、没有更多内容时不给展开。
 */
export function WakeNotice({ header, text, className }: { header: string; text: string; className?: string }) {
  const [open, setOpen] = useState(false);
  const rest = text.trim();
  const more = rest !== header;
  const label = open ? m.wake_notice_collapse() : m.wake_notice_expand();
  return (
    <div className={cn("mb-3.5 flex min-w-0 flex-col items-start", className)}>
      {more ? (
        <button
          type="button"
          aria-expanded={open}
          aria-label={`${header} · ${label}`}
          title={label}
          onClick={() => setOpen((v) => !v)}
          className="flex max-w-full min-w-0 cursor-pointer items-center gap-1.5 rounded-full border border-border bg-card px-3 py-1 text-label text-muted transition-colors hover:bg-hover-on-white hover:text-text"
        >
          <span className="truncate">{header}</span>
          <Icon name={open ? "chev-up" : "down"} className="size-3.5 shrink-0" />
        </button>
      ) : (
        <p className="max-w-full truncate rounded-full border border-border px-3 py-1 text-label text-muted">{header}</p>
      )}
      {open && (
        <div className="mt-2 max-h-80 w-full overflow-auto rounded-[16px] bg-raised px-4 py-3 text-small leading-5.5 break-words whitespace-pre-wrap text-muted">
          {rest}
        </div>
      )}
    </div>
  );
}

export function UserBubble({ text, at, standalone = false }: { text: string; at?: string; standalone?: boolean }) {
  const { attachments, text: words } = splitAttachments(text);
  return (
    <div className={cn("flex flex-col items-end gap-1", standalone && "mt-6 mb-2")}>
      <AttachmentList attachments={attachments} />
      {words.trim() && (
        <div className="max-w-[80%] rounded-[22px] bg-bubble px-4 py-2.5 text-read text-on-bubble leading-6 break-words whitespace-pre-wrap max-[600px]:max-w-[88%]">{words}</div>
      )}
      <div className="mt-0.5 flex items-center gap-1.5 text-small text-muted">
        <span className="tabular-nums">{at ? formatStamp(at) : ""}</span>
        {/* 复制的是用户写的话；只有附件时复制整段（含存放路径） */}
        <CopyButton text={words.trim() ? words : text} />
      </div>
    </div>
  );
}

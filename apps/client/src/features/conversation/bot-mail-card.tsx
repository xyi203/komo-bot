import { isBotNamed, useBots } from "@komo/api";
import { BotAvatar } from "@/features/bots/bot-avatar";
import { BotName } from "@/features/bots/bot-name";
import { mailKindLabel, oneLine, type BotMail, type SentMail } from "@/features/bots/mail";
import { Pill } from "@/features/items/parts";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 收件方对话里别的 bot 发来的一条（docs/redesign-bots.md §3）：头像、名字、类型标签（提问 / 交给你 / 告知 / 答复），
 * 注明不是用户说的，下面是正文。不用陶土橙。
 */
export function BotMailCard({ mail, className }: { mail: BotMail; className?: string }) {
  const bot = useBots().data?.bots.find((row) => isBotNamed(row, mail.from));
  return (
    <div className={cn("mb-3.5 min-w-0 rounded-[22px] bot-bubble px-4 py-3", className)}>
      <div className="flex min-w-0 items-center gap-2.5">
        <BotAvatar bot={bot ?? { name: mail.from }} />
        <BotName bot={bot ?? { name: mail.from, default: false }} className="text-label font-semibold" />
        <Pill tone="off">{mailKindLabel(mail.kind)}</Pill>
        <span className="num ml-auto shrink-0 text-small text-faint">{mail.id}</span>
      </div>
      <p className="mt-1 mb-0 text-small text-muted">{m.bot_mail_not_owner()}</p>
      {mail.body && <div className="mt-2 text-read leading-6 break-words whitespace-pre-wrap">{mail.body}</div>}
    </div>
  );
}

const SENT_LINE = {
  question: m.bot_mail_sent_question,
  handoff: m.bot_mail_sent_handoff,
  status: m.bot_mail_sent_status,
  reply: m.bot_mail_sent_question,
};

/** 发件方对话里的一行「已问 X：…」；答复到了会作为一张卡出现在后面那一轮。 */
export function SentMailLine({ sent, className }: { sent: SentMail; className?: string }) {
  const line = SENT_LINE[sent.kind]({ name: sent.to, text: oneLine(sent.text) });
  return (
    <p title={sent.text} className={cn("mb-3.5 truncate text-label text-muted", className)}>
      {line}
    </p>
  );
}

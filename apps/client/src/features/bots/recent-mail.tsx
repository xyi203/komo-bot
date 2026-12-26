import { useBotMessages } from "@komo/api";
import { Pill } from "@/features/items/parts";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { m } from "@/paraglide/messages.js";
import { mailKindLabel, oneLine } from "./mail";

const hint = "shrink-0 text-small text-muted";

/** 「最近往来」：和别的 bot 的提问、交接、告知（含用户转来的），展开才取。 */
export function RecentMail({ id }: { id: string }) {
  const mail = useBotMessages(id, true);
  const list = mail.data?.messages ?? [];
  const note = "m-0 px-2 text-label text-faint";
  if (mail.isError) return <p className={note}>{m.activity_error({ message: errorText(mail.error) })}</p>;
  if (!mail.data) return <p className={note}>{m.sessions_loading()}</p>;
  if (!list.length) return <p className={note}>{m.bot_mail_none()}</p>;
  return (
    <div>
      {list.map((item) => (
        <div key={item.id} className="rounded-inner px-2 py-1.5 text-label leading-5">
          <div className="flex min-w-0 items-center gap-2">
            <Pill tone="off">{mailKindLabel(item.kind)}</Pill>
            <span className="min-w-0 flex-1 truncate">{item.subject || oneLine(item.body)}</span>
            <span className={hint}>{formatRelative(item.at)}</span>
          </div>
          <p className="m-0 truncate text-small text-muted">
            {item.from === id ? m.bot_mail_to({ name: item.to_name }) : m.bot_mail_from({ name: item.from_name })}
            {item.reply
              ? ` · ${m.bot_mail_reply_line({ text: oneLine(item.reply.body, 60) })}`
              : item.kind !== "status"
                ? ` · ${m.bot_mail_waiting()}`
                : ""}
          </p>
        </div>
      ))}
    </div>
  );
}

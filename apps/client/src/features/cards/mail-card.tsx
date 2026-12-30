import type { MailCard as Content } from "@komo/protocol";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Input, Textarea } from "@/features/items/parts";
import { openSettings } from "@/features/settings/store";
import { m } from "@/paraglide/messages.js";
import { CardShell } from "./card-shell";
import { badRecipient, draftOf, recipientsOf, syncDraft, type MailForm } from "./mail-draft";
import { useCardAction } from "./use-card-action";

const field = "narrow:h-11 narrow:text-[16px]";

/** 要发的一封邮件：能改主题、收件人、抄送、正文。只有点按钮才发，输入框里按回车什么也不做（所以不用 `<form>`）。 */
export function MailCard({ id, card }: { id: string; card: Content }) {
  const { busy, fail, act } = useCardAction(id);
  const [draft, setDraft] = useState(() => draftOf(card));
  const [ccOpen, setCcOpen] = useState(false);
  const [tried, setTried] = useState(false);
  const synced = syncDraft(draft, card);
  if (synced !== draft) setDraft(synced);
  const { form, stale } = synced;
  const edit = (key: keyof MailForm) => (event: { target: { value: string } }) => setDraft({ ...synced, form: { ...form, [key]: event.target.value } });

  const body = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = body.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [form.body]);

  const to = recipientsOf(form.to, card.to);
  const cc = recipientsOf(form.cc, card.cc);
  const bad = badRecipient([...to, ...cc]);
  const problem = !to.length ? m.card_mail_no_recipient() : bad ? m.card_mail_bad_address({ address: bad }) : "";
  const send = (choice: "once" | "always") => {
    setTried(true);
    if (problem) return;
    void act({ choice, mail: { rev: card.rev, to, cc, subject: form.subject, body: form.body } });
  };

  const address = { type: "text", inputMode: "email", autoCapitalize: "off", autoCorrect: "off", spellCheck: false, disabled: busy, className: field } as const;
  return (
    <CardShell label={form.subject || card.app} busy={busy} fail={fail}>
      <p className="m-0 flex items-center gap-2.5 text-read leading-6 font-semibold text-text">
        <Icon name="mail" className="size-4.5 shrink-0 text-muted" />
        <span className="min-w-0 truncate">{card.app}</span>
      </p>
      {stale && (
        <p role="status" className="mt-2 mb-0 text-label leading-5 text-pill-wait-ink">
          {m.card_mail_stale()}
        </p>
      )}
      <div className="mt-3 flex flex-col gap-2">
        {card.from && (
          <Row label={m.card_mail_from()}>
            <span className="min-w-0 flex-1 text-label [overflow-wrap:anywhere]">{card.from}</span>
          </Row>
        )}
        <Row label={m.card_mail_to()}>
          <Input aria-label={m.card_mail_to()} aria-invalid={tried && !!problem} value={form.to} onChange={edit("to")} {...address} />
          {!ccOpen && !form.cc && (
            <Button size="sm" className="narrow:h-11" disabled={busy} onClick={() => setCcOpen(true)}>
              {m.card_mail_cc()}
            </Button>
          )}
        </Row>
        {(ccOpen || !!form.cc) && (
          <Row label={m.card_mail_cc()}>
            <Input aria-label={m.card_mail_cc()} value={form.cc} onChange={edit("cc")} {...address} />
          </Row>
        )}
        {tried && problem && (
          <p role="alert" className="m-0 text-label leading-5 text-negative">
            {problem}
          </p>
        )}
        {card.bcc.length > 0 && <p className="m-0 text-small text-muted [overflow-wrap:anywhere]">{m.card_mail_bcc({ names: card.bcc.join(", ") })}</p>}
        <Row label={m.card_mail_subject()}>
          <Input aria-label={m.card_mail_subject()} value={form.subject} onChange={edit("subject")} disabled={busy} className={field} />
        </Row>
        <Textarea
          ref={body}
          aria-label={m.card_mail_body()}
          value={form.body}
          onChange={edit("body")}
          readOnly={!!card.body_locked}
          disabled={busy}
          className="max-h-72 resize-none narrow:text-[16px]"
        />
        {card.body_locked && <p className="m-0 text-small text-muted">{card.body_locked}</p>}
        {card.quoted && <p className="m-0 text-small text-muted">{m.card_mail_quoted()}</p>}
        {card.attachments.length > 0 && <p className="m-0 text-small text-muted [overflow-wrap:anywhere]">{m.card_mail_attachments({ names: card.attachments.join(", ") })}</p>}
      </div>
      <div className="mt-3 flex justify-end gap-2">
        <Button className="narrow:h-11" disabled={busy} onClick={() => void act({ choice: "no" })}>
          {m.card_mail_discard()}
        </Button>
        <span className="inline-flex gap-px">
          <Button variant="primary" className="rounded-r-none narrow:h-11" disabled={busy} onClick={() => send("once")}>
            {m.card_mail_send()}
          </Button>
          {/* 非 modal：菜单里打开设置弹窗时两层焦点锁会打架 */}
          <DropdownMenu modal={false}>
            <DropdownMenuTrigger asChild>
              <Button variant="primary" aria-label={m.card_mail_more()} className="rounded-l-none px-2.5 narrow:h-11 narrow:min-w-11" disabled={busy}>
                <Icon name="down" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-auto">
              <DropdownMenuItem onSelect={() => send("always")}>{m.card_mail_send_always()}</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => openSettings("permissions")}>{m.card_mail_rules()}</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </span>
      </div>
    </CardShell>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-center gap-2">
      <span className="w-14 shrink-0 text-label text-muted">
        {label}
      </span>
      {children}
    </div>
  );
}

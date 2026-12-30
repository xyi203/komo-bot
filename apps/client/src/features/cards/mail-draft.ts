import type { MailCard } from "@komo/protocol";

/** 收件人一栏拆成一条条：逗号、分号分开，引号与尖括号里的不算（`"Doe, John" <j@x.com>`）。 */
export function splitRecipients(text: string): string[] {
  return (text.match(/(?:"[^"]*"|<[^>]*>|[^,;，；\n"<]|["<])+/g) ?? []).map((part) => part.trim()).filter(Boolean);
}

/** 第一条认不出地址的；都认得是 `undefined`。 */
export function badRecipient(list: readonly string[]): string | undefined {
  return list.find((entry) => !/^[^\s@<>]+@[^\s@<>]+$/.test((/<([^<>]*)>$/.exec(entry)?.[1] ?? entry).trim()));
}

/** 没改过的一栏原样带回：原来的名字里可能有没加引号的逗号。 */
export const recipientsOf = (text: string, original: string[]) => (text === original.join(", ") ? original : splitRecipients(text));

export interface MailForm {
  subject: string;
  to: string;
  cc: string;
  body: string;
}

export interface MailDraft {
  /** 这份表单是照哪一版草稿填的。 */
  card: MailCard;
  form: MailForm;
  /** 用户改着的时候草稿换了一版：提醒再看一遍。 */
  stale: boolean;
}

const formOf = (card: MailCard): MailForm => ({ subject: card.subject, to: card.to.join(", "), cc: card.cc.join(", "), body: card.body });

export const draftOf = (card: MailCard): MailDraft => ({ card, form: formOf(card), stale: false });

/** 同一版（普通的重取）保留用户改的；换了版就换成新内容。 */
export function syncDraft(draft: MailDraft, card: MailCard): MailDraft {
  if (card.rev === draft.card.rev) return draft;
  const before = formOf(draft.card);
  const edited = (Object.keys(before) as (keyof MailForm)[]).some((key) => draft.form[key] !== before[key]);
  return { ...draftOf(card), stale: draft.stale || edited };
}

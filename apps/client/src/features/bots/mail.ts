import type { BotMessageKind } from "@komo/protocol";
import { m } from "@/paraglide/messages.js";

// bot 之间的消息（docs/redesign-bots.md §3）：类型标签与一行摘要，面板「最近往来」与对话里的卡片共用。

const KIND: Record<BotMessageKind, () => string> = {
  question: m.bot_mail_kind_question,
  handoff: m.bot_mail_kind_handoff,
  status: m.bot_mail_kind_status,
  reply: m.bot_mail_kind_reply,
};

export function mailKindLabel(kind: BotMessageKind): string {
  return KIND[kind]();
}

export function isMailKind(value: string): value is BotMessageKind {
  return value in KIND;
}

/** 正文压成一行，过长截断。 */
export function oneLine(text: string, max = 80): string {
  const flat = text.split(/\s+/).filter(Boolean).join(" ");
  return flat.length > max ? `${flat.slice(0, max)}…` : flat;
}

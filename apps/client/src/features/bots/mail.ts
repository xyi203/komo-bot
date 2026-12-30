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

/** 正文压成一行，过长截断。 */
export function oneLine(text: string, max = 80): string {
  const flat = text.split(/\s+/).filter(Boolean).join(" ");
  return flat.length > max ? `${flat.slice(0, max)}…` : flat;
}

/** 对话里一条 bot 发来的消息（唤醒抬头，见 komo-gateway `service/bot_messages.rs` 的 `wake_text` 与 `reply`）。 */
export interface BotMail {
  /** 发件 bot 的名字。 */
  from: string;
  kind: BotMessageKind;
  id: string;
  /** 抬头以下的正文，去掉给模型看的答复提示。 */
  body: string;
}

// 2026-12-10 前的抬头写的是「不是主人说的」，旧对话里还留着，两种都认。
const WAKE_MAIL: [RegExp, BotMessageKind][] = [
  [/^\[唤醒 · 来自 bot (.+) 的提问 (m\d+)，不是(?:用户|主人)说的\]$/, "question"],
  [/^\[唤醒 · bot (.+) 交给你一件事 (m\d+)，不是(?:用户|主人)说的\]$/, "handoff"],
  [/^\[来自 bot (.+) 的告知 (m\d+)，不用回，不是(?:用户|主人)说的\]$/, "status"],
  [/^\[唤醒 · bot (.+) 答复了你的(?:提问|交办) (m\d+)，不是(?:用户|主人)说的\]$/, "reply"],
];
// `komo bot reply` 是 2026-12-30 前的写法，旧对话里还留着。
const MODEL_HINT = /\n\n（(?:答复：|做完用 )(?:tools\.task\(|komo bot reply)[\s\S]*$/;

/** 用户消息位置上的文字是不是 bot 发来的（提问、交接、告知、答复）；不是返回 null。 */
export function botMailOf(text: string): BotMail | null {
  const trimmed = text.trimStart();
  const cut = trimmed.indexOf("\n");
  const head = (cut < 0 ? trimmed : trimmed.slice(0, cut)).trim();
  for (const [pattern, kind] of WAKE_MAIL) {
    const hit = pattern.exec(head);
    if (!hit) continue;
    const body = cut < 0 ? "" : trimmed.slice(cut + 1).replace(MODEL_HINT, "").trim();
    return { from: hit[1]!, kind, id: hit[2]!, body };
  }
  return null;
}

/** 发件方对话里的一行（内核把 `bot.sent` 投成 `line.reply`，首行 `[已发给 bot 名字 · 种类 id]`）。 */
export interface SentMail {
  to: string;
  kind: BotMessageKind;
  id: string;
  text: string;
}

const SENT = /^\[已发给 bot (.+) · (question|handoff|status) (m\d+)\]\n?([\s\S]*)$/;

export function sentMailOf(text: string): SentMail | null {
  const hit = SENT.exec(text.trim());
  if (!hit) return null;
  return { to: hit[1]!, kind: hit[2] as BotMessageKind, id: hit[3]!, text: hit[4] ?? "" };
}

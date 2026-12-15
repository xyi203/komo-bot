/**
 * bot 不说话的记号（`NO_REPLY`）：被定时、监听、worker 交回唤醒的一轮，bot 判断不值得转告时整段只回它。
 * Gateway 只拿它决定投不投递、起不起标题（`komo_kernel::types::chat::is_silent_reply`），协议里没有字段标记，
 * 网页按同一条规则自己认：去掉首尾空白，再去掉首尾的反引号 / 引号 / 「」后整段等于记号；夹在别的话里不算。
 */
export const SILENT_REPLY = "NO_REPLY";

const WRAP = /^[`"'「」]+|[`"'「」]+$/g;

function unwrap(text: string): string {
  return text.trim().replace(WRAP, "").trim();
}

/** 这段回答是不是不说话的记号（同 Rust 的 `is_silent_reply`）。 */
export function isSilentReply(text: string | null | undefined): boolean {
  return !!text && unwrap(text) === SILENT_REPLY;
}

/** 正在流出来的回答可能是记号的开头（`N`、`NO_RE`…）：先别显示，免得闪一下 `NO_REPLY`。 */
export function maybeSilentReply(text: string | null | undefined): boolean {
  const core = text ? unwrap(text) : "";
  return !!core && SILENT_REPLY.startsWith(core);
}

import type { ItemAsk } from "@komo/protocol";

/**
 * 输入框在答哪条提问：这段对话自己问的、不要密钥的未答提问恰好一条时就是它。
 * 任务问的要唤醒任务，密钥只能在卡片里填；两条以上分不清答哪条。
 */
export function pickTypedAsk(asks: readonly ItemAsk[], session: string): ItemAsk | undefined {
  const own = asks.filter((ask) => ask.question.session === session && !ask.question.secret);
  return own.length === 1 ? own[0] : undefined;
}

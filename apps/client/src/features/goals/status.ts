import type { ActivityAttention, MatterStatus } from "@komo/protocol";

/** 药丸的色调：在等你琥珀，结案灰，其余默认。 */
export function displayTone(status: MatterStatus | undefined): "wait" | "off" | undefined {
  if (!status) return undefined;
  if (status === "needs_you") return "wait";
  if (status === "done" || status === "canceled") return "off";
  return undefined;
}

/** 顶部「等你处理」卡片点击后跳转到对应事项详情的目标 ID（未关联事项返回 undefined）。 */
export function attentionMatterId(card: ActivityAttention): string | undefined {
  if (card.kind === "ask") return card.ask.matter;
  if (card.kind === "intervention") return card.matter;
  return undefined;
}

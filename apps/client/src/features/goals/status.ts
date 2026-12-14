import type { ActivityAttention, ActivityResponse, MatterStatus } from "@komo/protocol";

/** 药丸的色调：在等你琥珀，等待失效 / 没有唤醒红，不再追踪灰。 */
export function displayTone(status: MatterStatus | undefined): "wait" | "bad" | "off" | undefined {
  if (!status) return undefined;
  if (status.display === "stale" || status.no_wake) return "bad";
  if (status.display === "needs_you") return "wait";
  if (status.display === "parked" || status.display === "done" || status.display === "canceled" || status.display === "retired") {
    return "off";
  }
  return undefined;
}

/** 顶部「等你处理」卡片点击后跳转到对应事项详情的目标 ID（未关联事项返回 undefined）。 */
export function attentionMatterId(card: ActivityAttention): string | undefined {
  if (card.kind === "ask") return card.ask.matter;
  if (card.kind === "intervention") return card.matter;
  return undefined;
}

/** 校验 `GET /v1/activity` 约定：已进入「等你处理」的 `NeedsYou` 事项不重复出现在追踪中事项列表。 */
export function visibleTrackedItems(activity: ActivityResponse) {
  return activity.tracked.items.filter((row) => row.status.display !== "needs_you");
}

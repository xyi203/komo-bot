import type { BotStatus } from "@komo/protocol";
import { m } from "@/paraglide/messages.js";

/** 一行状态用的词：需要你处理 / 等你回答 / 运行中 / 空闲。 */
const STATUS: Record<BotStatus, () => string> = {
  needs_you: m.bots_status_needs_you,
  asking: m.bots_status_asking,
  running: m.bots_status_running,
  idle: m.bots_status_idle,
};
export const statusLabel = (status: BotStatus) => STATUS[status]();

/** 在等用户的两种状态（排在列表前面、带琥珀圈）。 */
export const needsOwner = (status: BotStatus) => status === "needs_you" || status === "asking";

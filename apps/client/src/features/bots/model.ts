import type { BotRow, BotStatus } from "@komo/protocol";
import { formatWhen } from "@/features/goals/model";
import { m } from "@/paraglide/messages.js";

/** 一行状态用的词：需要你处理 / 等你回答 / 运行中 / 空闲。 */
const STATUS: Record<BotStatus, () => string> = {
  needs_you: m.bots_status_needs_you,
  asking: m.bots_status_asking,
  running: m.bots_status_running,
  idle: m.bots_status_idle,
};
export const statusLabel = (status: BotStatus) => STATUS[status]();

/** 在等主人的两种状态（排在列表前面、带琥珀圈）。 */
export const needsOwner = (status: BotStatus) => status === "needs_you" || status === "asking";

/** 沙箱档位的取值（同 config.toml 的 `sandbox`）。 */
export const SANDBOXES = ["full", "workspace-write", "read-only"] as const;
export type Sandbox = (typeof SANDBOXES)[number];

const SANDBOX_LABEL: Record<Sandbox, () => string> = {
  full: m.bots_sandbox_full,
  "workspace-write": m.bots_sandbox_workspace,
  "read-only": m.bots_sandbox_read_only,
};
const SANDBOX_HINT: Record<Sandbox, () => string> = {
  full: m.bots_sandbox_full_hint,
  "workspace-write": m.bots_sandbox_workspace_hint,
  "read-only": m.bots_sandbox_read_only_hint,
};
export const isSandbox = (value: string): value is Sandbox => (SANDBOXES as readonly string[]).includes(value);
export const sandboxLabel = (value: string) => (isSandbox(value) ? SANDBOX_LABEL[value]() : value);
export const sandboxHint = (value: Sandbox) => SANDBOX_HINT[value]();

/** 顶栏上"下一次 automation"一句；没有排上的是 `null`。 */
export const nextAutomationText = (bot: Pick<BotRow, "next_automation_at">): string | null =>
  bot.next_automation_at ? m.bots_next_automation({ when: formatWhen(bot.next_automation_at) }) : null;

/** bot 名在地址里的写法。 */
export const botParams = (id: string) => ({ id });

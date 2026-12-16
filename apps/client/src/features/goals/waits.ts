import type { MatterTrigger, MonitorSummary } from "@komo/protocol";

export function matchesMonitor(trigger: MatterTrigger, monitor: MonitorSummary) {
  return trigger.kind === "monitor" && trigger.session === monitor.session && trigger.monitor === monitor.handle.replace(/^#/, "");
}

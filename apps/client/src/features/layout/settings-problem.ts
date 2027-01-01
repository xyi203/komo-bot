import { useConfigIssueCount } from "@komo/api";
import { m } from "@/paraglide/messages.js";

/** 设置入口上的提醒：配置检查有提醒时带一个黄点，悬停写条数。 */
export function useSettingsProblem() {
  const issues = useConfigIssueCount();
  return issues > 0 ? { problem: true, label: m.nav_settings_issues({ count: issues }) } : { problem: false, label: m.nav_settings() };
}

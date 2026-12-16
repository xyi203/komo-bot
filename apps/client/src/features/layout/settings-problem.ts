import { useConfigIssueCount } from "@komo/api";
import { useConnection } from "@/lib/connection";
import { m } from "@/paraglide/messages.js";

/** 设置入口上的提醒：连不上与重连中的点；配置检查有提醒时也带一个黄点（连接问题优先，红点盖过黄点）。侧栏与底部标签栏共用。 */
export function useSettingsProblem() {
  const connection = useConnection();
  const issues = useConfigIssueCount();
  const problem = connection ?? (issues > 0 ? "config" : null);
  const label = problem === "down" ? m.conn_down() : problem === "retrying" ? m.conn_retrying() : problem === "config" ? m.nav_settings_issues({ count: issues }) : m.nav_settings();
  return { problem, label };
}

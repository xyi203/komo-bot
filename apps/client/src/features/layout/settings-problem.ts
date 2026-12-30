import { useConfigIssueCount } from "@komo/api";
import { useConnection } from "@/lib/connection";
import { m } from "@/paraglide/messages.js";

/**
 * 设置入口上的提醒：连不上与重连中的点；配置检查有提醒时带一个黄点。连接排在前面，悬停写排在最前的那个。
 */
export function useSettingsProblem() {
  const connection = useConnection();
  const issues = useConfigIssueCount();
  const problem = connection ?? (issues > 0 ? "config" : null);
  const label =
    problem === "down" ? m.conn_down()
    : problem === "retrying" ? m.conn_retrying()
    : problem === "config" ? m.nav_settings_issues({ count: issues })
    : m.nav_settings();
  return { problem, label };
}

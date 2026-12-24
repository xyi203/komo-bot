import { memoryProblem, useConfigIssueCount, useMemoryStatus } from "@komo/api";
import { useConnection } from "@/lib/connection";
import { m } from "@/paraglide/messages.js";

/**
 * 设置入口上的提醒：连不上与重连中的点；配置检查有提醒、记忆服务没配或连不上时带一个黄点。
 * 依次是连接、配置、记忆，悬停写排在最前的那个。
 */
export function useSettingsProblem() {
  const connection = useConnection();
  const issues = useConfigIssueCount();
  const memory = memoryProblem(useMemoryStatus().data);
  const problem = connection ?? (issues > 0 ? "config" : memory ? "memory" : null);
  const label =
    problem === "down" ? m.conn_down()
    : problem === "retrying" ? m.conn_retrying()
    : problem === "config" ? m.nav_settings_issues({ count: issues })
    : problem === "memory" ? (memory === "none" ? m.nav_settings_memory_none() : m.nav_settings_memory_down())
    : m.nav_settings();
  return { problem, label };
}

import type { McpIssue } from "@komo/protocol";
import { m } from "@/paraglide/messages.js";

/** 一台 MCP 服务器为什么连不上、该做什么：按种类说人话。服务方的原话（`issue.reason`）另起一行，不翻译。 */
export function issueText(issue: McpIssue): string {
  switch (issue.kind) {
    case "missing_secret":
      return m.mcp_issue_missing_secret({ name: issue.reason ?? "?" });
    case "spawn":
      return m.mcp_issue_spawn();
    case "unreachable":
      return m.mcp_issue_unreachable();
    case "timeout":
      return m.mcp_issue_timeout();
    case "forbidden":
      return issue.reason ? m.mcp_issue_forbidden() : m.mcp_issue_forbidden_silent();
    case "http":
      if (issue.status === 404) return m.mcp_issue_not_found();
      return (issue.status ?? 0) >= 500 ? m.mcp_issue_server({ status: issue.status ?? 0 }) : m.mcp_issue_http({ status: issue.status ?? 0 });
    case "auth":
      return m.mcp_issue_auth();
    default:
      return m.mcp_issue_other();
  }
}

/** 要不要把原话也摆出来：缺密钥时名字已经写进那句话里了。 */
export const issueReason = (issue: McpIssue) => (issue.kind === "missing_secret" ? undefined : issue.reason);

/** 原话里带的链接（例如去哪里启用这个 API）。来自服务方，写坏了就不显示。 */
export function issueLink(issue: McpIssue): { href: string; host: string } | null {
  if (!issue.link || !URL.canParse(issue.link)) return null;
  const url = new URL(issue.link);
  return url.protocol === "https:" ? { href: url.href, host: url.host } : null;
}

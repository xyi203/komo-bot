import type { McpToolView, ToolPermission } from "@komo/protocol";

/** 配置里的名字给人看的样子：`outlook` → `Outlook`。 */
export const appName = (name: string) => name.charAt(0).toUpperCase() + name.slice(1);

/** 工具给人看的名字：服务器给了就用它的，没给就把 `create_reply_draft`、`HassListAddItem` 拆成词。 */
export function toolName(tool: Pick<McpToolView, "name" | "title">): string {
  if (tool.title) return tool.title;
  const words = tool.name
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean)
    .join(" ");
  return appName(words.toLowerCase()) || tool.name;
}

/** 一组工具是哪一档；不一样时是 `null`（部分自定义）。 */
export const groupPermission = (tools: readonly McpToolView[]): ToolPermission | null =>
  tools.every((tool) => tool.permission === tools[0]?.permission) ? (tools[0]?.permission ?? null) : null;

/** 名字或说明里有没有搜的字。 */
export function matchesTool(tool: McpToolView, query: string): boolean {
  const wanted = query.trim().toLowerCase();
  return [toolName(tool), tool.name, tool.description ?? ""].some((text) => text.toLowerCase().includes(wanted));
}

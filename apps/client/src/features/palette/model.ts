const uuid = /\b[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}\b/gi;
const header = /^…?\[(?:(?:唤醒\s*·|后台任务\s*#|监听\s*#)[^\]]*|komo)\]\s*/;

export function preview(text?: string): string {
  return (text ?? "")
    .trim()
    .replace(/^(?:用户|助手|标题|工具 [^：]+)：\s*/, "")
    .replace(header, "")
    .replace(uuid, "")
    .replace(/\s+/g, " ")
    .replace(/^[ ·：:]+|[ ·：:]+$/g, "");
}

export function selectedIndex(items: readonly { key: string }[], key: string | null): number {
  return Math.max(0, items.findIndex((item) => item.key === key));
}

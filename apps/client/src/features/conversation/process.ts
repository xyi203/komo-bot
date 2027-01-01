import type { Call, ProcessItem } from "./model";

// 过程分组照 DeepSeek Harness 的 Chat（ui-chat/conversation-nodes）：同一轮里相邻的思考与工具调用并成一组，
// 回复、插话把组截断；回复始终可见，收起一轮只收过程。组标题按工具类别次数排序取前三。

export type Category =
  | "thinking"
  | "read"
  | "search"
  | "write"
  | "edit"
  | "commands"
  | "code"
  | "subagents"
  | "waiting"
  | "items"
  | "memory"
  | "agent"
  | "tools";

const TOOL_CATEGORY: Record<string, Category> = {
  bash: "commands",
  read: "read",
  rg: "search",
  write: "write",
  edit: "edit",
  codemode: "code",
  task: "subagents",
  agent_turn: "agent",
};

function bashCommandCategory(command: string): Category {
  const stripped = command
    .trimStart()
    .replace(/^(?:cd\s+(?:'[^']*'|"[^"]*"|\S+)\s*&&\s*)+/, "")
    .trimStart();
  if (/^komo\s+worker\s+(?:start|send)(?:\s|$)/.test(stripped)) return "subagents";
  if (/^komo\s+(?:automation|bg)(?:\s|$)/.test(stripped)) return "waiting";
  if (/^komo\s+item(?:\s|$)/.test(stripped)) return "items";
  if (/^komo\s+memory\s+(?:recall|retain)(?:\s|$)/.test(stripped)) return "memory";
  return "commands";
}

export function categoryOf(call: { name: string; args?: unknown }): Category {
  if (call.name === "bash" && call.args && typeof call.args === "object") {
    const args = call.args as Record<string, unknown>;
    const command = typeof args.command === "string" ? args.command : typeof args.cmd === "string" ? args.cmd : "";
    if (command) return bashCommandCategory(command);
  }
  return TOOL_CATEGORY[call.name] ?? "tools";
}

export const callBusy = (call: Call) => call.status === "running" || call.status === "planned";
export const callBad = (call: Call) => call.status === "failed" || call.status === "uncertain";

/** 一行详情：按这份字段顺序取第一个非空的字符串（所有工具同一份顺序，不按工具定制）。 */
const DETAIL_FIELDS = [
  "title", "description", "objective", "task", "task_name", "name", "question", "prompt", "message",
  "command", "cmd", "queries", "query", "pattern", "url", "uri", "file_path", "path", "target", "action", "status",
];

export function callDetail(call: { name: string; args: Record<string, unknown>; nested?: Call["nested"] }): string {
  // 外部 agent 的一整轮：参数里是说给它的话，不拿来当标题；在做哪一步更有用
  if (call.name === "agent_turn") return call.nested?.at(-1)?.tool ?? agentOf(call.args);
  for (const key of DETAIL_FIELDS) {
    const raw = call.args[key];
    const value = Array.isArray(raw) && raw.every((x) => typeof x === "string") ? raw.join(", ") : raw;
    if (typeof value === "string" && value.trim()) return value.replace(/\s+/g, " ").trim();
  }
  return call.name;
}

/** `agent` 或 `agent/模型`，与模型菜单里的写法一样。 */
export function agentOf(args: Record<string, unknown>): string {
  return [args.agent, args.model].filter((part) => typeof part === "string" && part).join("/");
}

/** 思考的预览：最近一个首行以换行结束的段落的首行。 */
export function thinkPreview(text: string): string {
  const paragraphs = text.split(/\n\s*\n/).filter((p) => p.trim());
  for (let i = paragraphs.length - 1; i >= 0; i--) {
    const p = paragraphs[i]!.trim();
    if (p.includes("\n") || i < paragraphs.length - 1 || /\n\s*$/.test(text)) return p.split("\n")[0]!.replace(/\*\*/g, "");
  }
  return paragraphs[0]?.split("\n")[0]!.replace(/\*\*/g, "") ?? "";
}

/**
 * 展开的过程组里步骤列表的样式。对话里（`capped`）限高自己滚，免得一组步骤把对话撑得很长；执行步骤面板本身就整块滚动，
 * 组不再限高——面板里再套一层限高盒子（滚动条常是隐藏的），取全文后卡片变高会把同组后面的思考、调用挤到裁切线下，看着像丢了。
 */
export function stepsListClass(capped: boolean): string {
  return capped ? "process-in mt-2 grid max-h-[min(400px,50vh)] grid-cols-[minmax(0,1fr)] gap-1 overflow-auto pl-6" : "process-in mt-2 grid grid-cols-[minmax(0,1fr)] gap-1 pl-6";
}

export type Step = { kind: "think"; id: string; text: string; cut?: string } | { kind: "call"; id: string; call: Call };
export type Segment = { kind: "steps"; id: string; steps: Step[] } | Extract<ProcessItem, { kind: "steer" | "text" }>;

/** 把一轮的过程切成段：相邻的思考与调用并成一组，回复、插话把组截断。 */
export function segments(process: ProcessItem[]): Segment[] {
  const out: Segment[] = [];
  for (const item of process) {
    if (item.kind !== "think" && item.kind !== "tools") {
      out.push(item);
      continue;
    }
    let seg = out[out.length - 1];
    if (!seg || seg.kind !== "steps") {
      seg = { kind: "steps", id: `s-${item.id}`, steps: [] };
      out.push(seg);
    }
    if (seg.kind !== "steps") continue;
    if (item.kind === "think") seg.steps.push(item);
    else seg.steps.push(...item.calls.map((call): Step => ({ kind: "call", id: call.id, call })));
  }
  return out;
}

export interface GroupSummary {
  /** 图标和标题的类别（结束的组取次数最多的那一类）。 */
  icon: Category;
  /** 结束的组：按次数降序取前三的类别；跑着的组：当前在跑的那一类（一个）。 */
  categories: Category[];
  /** 跑着的组才有：多于三类（标题末尾加"等"）。 */
  more: boolean;
  /** 跑着的组：在跑的调用的详情，或最近一段思考。 */
  detail?: string;
}

/**
 * 组标题的数据：结束了的按类别次数降序（同数按首次出现）取前三；在跑的写当前在跑的那个调用，
 * 没有就"正在分析请求"。文字由界面按语言拼。
 */
export function groupSummary(seg: Extract<Segment, { kind: "steps" }>, live: boolean): GroupSummary {
  const calls = seg.steps.filter((s): s is Extract<Step, { kind: "call" }> => s.kind === "call").map((s) => s.call);
  if (live) {
    const busy = calls.filter(callBusy).sort((a, b) => (a.startedAt ?? "").localeCompare(b.startedAt ?? "")).at(-1);
    if (busy) {
      const cat = categoryOf(busy);
      return { icon: cat, categories: [cat], more: false, detail: callDetail(busy) };
    }
    const think = seg.steps.findLast((s) => s.kind === "think");
    const last = think?.kind === "think"
      ? think.text.split(/\n\s*\n/).filter((p) => p.trim()).at(-1)?.replace(/\*\*/g, "").replace(/\s+/g, " ").trim()
      : undefined;
    return { icon: "thinking", categories: ["thinking"], more: false, detail: last || undefined };
  }
  const counts = new Map<Category, number>();
  for (const call of calls) {
    const cat = categoryOf(call);
    counts.set(cat, (counts.get(cat) ?? 0) + 1);
  }
  // sort 是稳定的：同数保留首次出现的顺序
  const ranked = [...counts].sort((a, b) => b[1] - a[1]).map(([cat]) => cat);
  if (!ranked.length) return { icon: "thinking", categories: ["thinking"], more: false };
  return { icon: ranked[0]!, categories: ranked.slice(0, 3), more: ranked.length > 3 };
}

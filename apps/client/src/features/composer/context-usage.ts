import type { SessionTree, TreeEntry, TreeMessage } from "@komo/api";
import type { ModelMenuEntry, WireEvent } from "@komo/protocol";
import type { View } from "@/features/conversation/model";

// 上下文构成：输入框的上下文环用它（原来右栏的「上下文」卡随右栏删了，docs/web.md §5）。原料来自会话树（GET /v1/sessions/{id}/tree）：沿 leafId 取当前分支，压缩过就只算
// 保留下来的部分；系统提示的各段与工具定义取路径上最新的 komo.system；衰减过的工具结果按 context_edit 的替换视图算。
// 各项按字节 / 4 估（komo 自己的窗口保护也这样估），再按上一次请求实报的 input_tokens 等比校准，
// 所以合计是实测、各项比例是估算。

export type PartKey = "messages" | "results" | "tools" | "memory" | "skills" | "project" | "system" | "summary";

export const PART_ORDER: PartKey[] = ["messages", "results", "tools", "memory", "skills", "project", "system", "summary"];

const encoder = new TextEncoder();
const bytes = (x: unknown): number => encoder.encode(typeof x === "string" ? x : JSON.stringify(x ?? "")).length;

interface ToolDef {
  name?: string;
  function?: { name?: string };
}
interface SystemData {
  model?: { sections?: Record<string, unknown>; toolsAdded?: ToolDef[]; toolsRemoved?: ToolDef[] }[];
}
interface CompactionData {
  summary?: string;
  text?: string;
  head?: unknown;
  data?: CompactionData;
  reason?: string;
  decision?: NonNullable<TreeEntry["details"]>["decision"];
}

const toolName = (t: ToolDef) => t.name ?? t.function?.name ?? "";

interface IdleCompaction {
  before: number;
  after: number;
}

export interface ContextParts {
  usageAfterHead?: number;
  idle?: IdleCompaction;
  est: Record<PartKey, number>;
  tools: { name: string; tokens: number }[];
}

export function contextParts(tree: SessionTree | null | undefined): ContextParts | null {
  if (!tree?.entries?.length) return null;
  const byId = new Map(tree.entries.map((e) => [e.id, e]));
  const path: TreeEntry[] = [];
  for (let id = tree.leafId; id && byId.has(id); id = byId.get(id)!.parentId) path.push(byId.get(id)!);
  path.reverse();

  const boundary = path.findLastIndex((e) => e.type === "compaction" || e.customType === "komo.compaction" || e.customType === "komo.reset");
  const marker = path[boundary];
  let start = 0;
  let summary = 0;
  let idle: IdleCompaction | undefined;
  let usageAfterHead: number | undefined;
  if (marker) {
    const outer = (marker.data ?? {}) as CompactionData;
    const legacy = outer.data ?? outer;
    const head = marker.firstKeptEntryId ?? String(outer.head ?? legacy.head ?? "");
    const reset = marker.customType === "komo.reset" || (head === marker.id && !marker.summary && !legacy.summary && !legacy.text);
    const kept = path.findIndex((entry) => entry.id === head);
    start = !reset && kept >= 0 && kept < boundary ? kept : boundary + 1;
    if (!reset) {
      summary = bytes(marker.summary ?? legacy.summary ?? legacy.text ?? "");
      const details = marker.details ?? legacy;
      const before = details.decision?.context_tokens;
      const after = details.decision?.post_compaction_tokens;
      if (details.reason === "idle" && typeof before === "number" && before > 0 && typeof after === "number" && after > 0) {
        idle = { before, after };
      }
    }
    // 保留段里的 assistant 用量仍是压缩前的请求。
    usageAfterHead = 0;
    for (const { message } of path.slice(boundary + 1)) {
      if (message?.role !== "assistant") continue;
      const input = (message as TreeMessage & { usage?: { input?: number } }).usage?.input;
      if (typeof input === "number" && input > 0) usageAfterHead = input;
    }
  }

  // komo.system 是增量：分段为 null 表示删掉，工具按 toolsAdded / toolsRemoved 增减，沿路径叠起来才是当前这份
  const sections: Record<string, unknown> = {};
  const toolMap = new Map<string, ToolDef>();
  for (const entry of path.slice(boundary + 1)) {
    if (entry.customType !== "komo.system") continue;
    const m = (entry.data as SystemData | undefined)?.model?.[0] ?? {};
    for (const [k, v] of Object.entries(m.sections ?? {})) {
      if (v == null) delete sections[k];
      else sections[k] = v;
    }
    for (const t of m.toolsAdded ?? []) toolMap.set(toolName(t), t);
    for (const t of m.toolsRemoved ?? []) toolMap.delete(toolName(t));
  }
  const tools = [...toolMap.values()];
  const edits = new Map<string, Partial<TreeMessage> | null>(
    path.filter((e) => e.type === "context_edit" && e.targetId).map((e) => [e.targetId!, e.replacement ?? null]),
  );

  const raw: Record<PartKey, number> = {
    messages: 0,
    results: 0,
    tools: tools.length ? bytes(tools) : 0,
    memory: bytes(sections.memory ?? ""),
    skills: bytes(sections.skills ?? ""),
    project: bytes(sections.project ?? ""),
    system: 0,
    summary,
  };
  for (const [k, v] of Object.entries(sections)) if (!["memory", "skills", "project"].includes(k)) raw.system += bytes(v);
  for (const entry of path.slice(start)) {
    if (entry.type !== "message" || !entry.message) continue;
    if (edits.get(entry.id) === null) continue;
    const message = edits.has(entry.id) ? { ...entry.message, ...edits.get(entry.id) } : entry.message;
    const blocks = typeof message.content === "string" ? [{ type: "text", text: message.content }] : (message.content ?? []);
    const size = blocks.reduce(
      (sum, b) => sum + (b.type === "text" ? bytes(b.text) : b.type === "toolCall" ? bytes(b.name) + bytes(b.arguments) : 0),
      0,
    );
    if (message.role === "toolResult") raw.results += size;
    else if (message.role === "user" && blocks[0]?.text?.startsWith("[已知记忆]")) raw.memory += size;
    else raw.messages += size;
  }
  const est = Object.fromEntries(Object.entries(raw).map(([k, b]) => [k, Math.round(b / 4)])) as Record<PartKey, number>;
  return { est, idle, usageAfterHead, tools: tools.map((t) => ({ name: toolName(t) || "?", tokens: Math.round(bytes(t) / 4) })) };
}

export interface ContextView {
  win: number;
  total: number;
  /** 有上一次请求实报的用量（没有就全是估算，或还没请求过）。 */
  measured: boolean;
  idle?: IdleCompaction;
  rows: { key: PartKey; tokens: number }[];
  tools: { name: string; tokens: number }[];
  scale: number;
}

/** 当前会话用的模型的上下文窗口：按事件里最近的模型找，找不到用默认模型。 */
export function windowOf(model: string | null | undefined, models: readonly ModelMenuEntry[] | undefined): number {
  const list = models ?? [];
  const entry = list.find((x) => x.model === model || x.id === model) ?? list.find((x) => x.default);
  return entry?.context_window ?? 0;
}

export function contextBoundary(event: Pick<WireEvent, "type" | "data">): boolean {
  return event.type === "conversation.boundary" || (event.type === "context.compacted" && (event.data as { outcome?: string } | null)?.outcome === "compacted");
}

export function contextView(
  view: View | undefined,
  tree: SessionTree | null | undefined,
  models: readonly ModelMenuEntry[] | undefined,
  events?: readonly Pick<WireEvent, "type" | "data">[],
): ContextView {
  const win = windowOf(view?.model, models);
  const parts = contextParts(tree);
  const sum = parts ? Object.values(parts.est).reduce((a, b) => a + b, 0) : 0;
  const latest = events?.findLast(
    (event) => contextBoundary(event) || (event.type === "message.assistant" && !!(event.data as { input_tokens?: number } | null)?.input_tokens),
  );
  const changed = latest && contextBoundary(latest);
  const reported = latest?.type === "message.assistant" ? (latest.data as { input_tokens: number }).input_tokens : undefined;
  const usage = changed ? 0 : reported ?? parts?.usageAfterHead ?? view?.usage ?? 0;
  const reset = latest?.type === "conversation.boundary";
  const idle = reset ? undefined : parts?.idle;
  const estimate = changed && !reset ? (latest.data as CompactionData).decision?.post_compaction_tokens : undefined;
  const total = reset ? 0 : usage || estimate || idle?.after || sum;
  const scale = parts && sum ? total / sum : 1;
  const rows = parts
    ? PART_ORDER.map((key) => ({ key, tokens: Math.round(parts.est[key] * scale) })).filter((r) => r.tokens > 0)
    : [];
  return { win, total, idle, measured: !!usage, rows, tools: parts?.tools ?? [], scale };
}

export const pctOf = (n: number, win: number) => (win ? (n / win) * 100 : 0);
/** 占比文字：≥10% 取整，≥0.1% 一位小数，更小写 `<0.1%`。 */
export function pctText(n: number, win: number): string {
  if (!win) return "—";
  const p = pctOf(n, win);
  return p >= 10 ? `${p.toFixed(0)}%` : p >= 0.1 ? `${p.toFixed(1)}%` : "<0.1%";
}

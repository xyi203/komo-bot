import type { NestedCallView } from "@komo/protocol";
import type { WireEvent } from "@komo/protocol";

// `WireEvent.data` 是 unknown（负载随 `type` 变）：这里给对话与轨迹用到的几种事件写下它们的形状，
// 字段都是可选的——旧 Gateway 少给一格不该让界面崩。

export interface ToolCallPayload {
  call_id: string;
  name: string;
  arguments?: Record<string, unknown>;
}

export interface AssistantPayload {
  text?: string;
  tool_calls?: ToolCallPayload[];
  provider_blocks?: unknown[];
  input_tokens?: number;
  output_tokens?: number;
  cache_read_tokens?: number;
  cache_write_tokens?: number;
  reasoning_tokens?: number;
  cost_usd?: number;
  lean_cut?: LeanCut;
}

export interface ToolResultPayload {
  call_id: string;
  status?: string;
  preview?: string;
  elapsed_ms?: number;
  lean_cut?: LeanCut;
  body?: {
    result?: {
      calls?: NestedCallView[];
      error?: string;
    };
  };
}

export interface MemoryUse {
  memory: string;
  /** `convention`（约定）或 `reference`（线索）。 */
  application?: string;
  revision?: number;
  /** 外部提供方条目注入时的正文（记忆库里没有它，见 {@link injectedUses}）。 */
  text?: string;
}

/**
 * `memory.injected` 带上的条目。外部条目不在记忆库里，正文在同一事件的 `external` 里（注入时记下的那句），
 * 并进对应的 use；旧事件没有 `external`。
 */
export function injectedUses(event: WireEvent): MemoryUse[] {
  const { uses = [], external = [] } = payload<{ uses: MemoryUse[]; external: { memory: string; text: string }[] }>(event);
  if (!external.length) return uses;
  const texts = new Map(external.map((x) => [x.memory, x.text]));
  return uses.map((use) => (texts.has(use.memory) ? { ...use, text: texts.get(use.memory) } : use));
}

export interface RunPayload {
  into?: string;
  reason?: string;
}

/**
 * lean 页（`?lean=true`）里截短或去掉的正文：键是字段路径（`preview`、`summary`、`tool_calls.0.arguments.code`、
 * `provider_blocks.0.thinking`……），值是原来的字节数。展开时按需取完整事件（`useFullEvent`）。
 */
export type LeanCut = Record<string, number>;

/** 这条事件在 `path` 这个字段（或它底下的）有没有被截短 / 去掉。 */
export function cutAt(event: WireEvent, path: string): boolean {
  const cut = payload<{ lean_cut: LeanCut }>(event).lean_cut;
  if (!cut) return false;
  return Object.keys(cut).some((key) => key === path || key.startsWith(`${path}.`));
}

/** 完整的 `message.assistant` 里这次调用的参数；取不到就是 undefined。 */
export function fullArguments(event: WireEvent | undefined, callId: string): Record<string, unknown> | undefined {
  if (!event) return undefined;
  return payload<AssistantPayload>(event).tool_calls?.find((call) => call.call_id === callId)?.arguments;
}

/** 事件负载按需收窄；没有负载当空对象。 */
export function payload<T>(event: WireEvent): Partial<T> {
  return (event.data && typeof event.data === "object" ? event.data : {}) as Partial<T>;
}

/**
 * 推理摘要：Responses 的 `reasoning.summary`，Anthropic 的 `thinking` 块。
 */
export function thinkingOf(blocks: unknown[] | undefined): string {
  return (Array.isArray(blocks) ? blocks : [])
    .map((block) => {
      const b = block as { type?: string; summary?: { text?: string }[]; thinking?: string };
      if (b.type === "reasoning") return (b.summary ?? []).map((x) => x.text ?? "").join("");
      if (b.type === "thinking") return b.thinking ?? "";
      return "";
    })
    .join("")
    .trim();
}

const WAKE_PREFIX = /^\[(?:唤醒\s*·|后台(?:任务|命令|脚本|作业)\s*#|监听\s*#)/;
/** Gateway 自己发给 bot 的长提示（「主动看看」的巡检说明，见 komo-gateway service/look_around.rs）：不是用户写的话，一样折成一行。 */
const BUILTIN_PROMPT = /^这是一次只读的「主动看看」/;

/**
 * 唤醒抬头（`[唤醒 · …]` / `[后台任务 #…]` / `[后台命令 #…]` / `[后台脚本 #…]` / `[监听 #…]`）与内置巡检提示：
 * 对话里不画，执行步骤里取首行显示；
 * 普通用户消息返回 null。
 */
export function wakeHeaderOf(text: string): string | null {
  const trimmed = text.trimStart();
  if (!WAKE_PREFIX.test(trimmed) && !BUILTIN_PROMPT.test(trimmed)) return null;
  return trimmed.split("\n", 1)[0]?.trim() || null;
}

// 旧事件流把 item.answer 和 task.result 都投成 message.user，只在匹配网关完整格式时替换显示。
export function answeredQuestion(text: string) {
  const match = /^\[唤醒 · 用户答复 .+ #[qc]\d+\] 问：([\s\S]+?)\n答：([\s\S]+)$/.exec(text);
  if (match) return { question: match[1]!, answer: match[2]!.replace(/（推荐项）$/, "") };
}

export function workerReport(text: string) {
  const match = /^\[后台任务 #([\da-z]+)「(.+)」.+\]\n\n[\s\S]*（这是后台任务交回的结果，不是用户发来的消息；用户看不到上面这段，请把结论转告用户。）$/.exec(text);
  if (match) return { handle: match[1]!, title: match[2]! };
}

/** 点掉一张卡片（`#c…`）留下的记录：做的是什么、点了哪个。命令原文不带，要看去执行步骤。 */
export function cardAnswer(text: string) {
  if (!/^\[唤醒 · 用户答复 [^\]]+ #c\d+\] /.test(text)) return;
  const said = answeredQuestion(text);
  return said && { title: said.question.split("：", 1)[0]!, answer: said.answer, declined: /^(不允许|先不连)$/.test(said.answer) };
}

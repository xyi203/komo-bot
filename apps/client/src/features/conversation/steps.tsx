import { useFullEvent } from "@komo/api";
import type { NestedCallView } from "@komo/protocol";
import { useState, type ReactNode } from "react";
import { CopyButton } from "@/components/copy-button";
import { Icon, type IconName } from "@/components/icon";
import { Markdown } from "@/components/markdown";
import { Spinner } from "@/components/spinner";
import { formatMs } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import type { Call } from "./model";
import { agentOf, callBad, callBusy, callDetail, categoryOf, groupSummary, stepsListClass, thinkPreview, type Category, type Segment, type Step } from "./process";
import { useConversation } from "./context";
import { fullArguments, payload, thinkingOf, type AssistantPayload, type ToolResultPayload } from "./events";

export const CATEGORY_ICON: Record<Category, IconName> = {
  thinking: "think",
  read: "eye",
  search: "search",
  write: "edit",
  edit: "edit",
  commands: "term",
  code: "code",
  subagents: "worker",
  waiting: "clock",
  items: "target",
  memory: "memory",
  agent: "bot",
  tools: "plug",
};

// 类别名（进行中 / 已完成 / 接在"并"或"and"后面 / 三类并列里接在前一项后面的写法）。
const LIVE: Record<Category, () => string> = {
  thinking: () => m.cat_thinking_live(),
  read: () => m.cat_read_live(),
  search: () => m.cat_search_live(),
  write: () => m.cat_write_live(),
  edit: () => m.cat_edit_live(),
  commands: () => m.cat_commands_live(),
  code: () => m.cat_code_live(),
  subagents: () => m.cat_subagents_live(),
  waiting: () => m.cat_waiting_live(),
  items: () => m.cat_items_live(),
  memory: () => m.cat_memory_live(),
  agent: () => m.cat_agent_live(),
  tools: () => m.cat_tools_live(),
};
const DONE: Record<Category, [lead: () => string, then: () => string, and: () => string]> = {
  thinking: [() => m.cat_thinking_done(), () => m.cat_thinking_done(), () => m.cat_thinking_done()],
  read: [() => m.cat_read_done(), () => m.cat_read_done_then(), () => m.cat_read_done_and()],
  search: [() => m.cat_search_done(), () => m.cat_search_done_then(), () => m.cat_search_done_and()],
  write: [() => m.cat_write_done(), () => m.cat_write_done_then(), () => m.cat_write_done_and()],
  edit: [() => m.cat_edit_done(), () => m.cat_edit_done_then(), () => m.cat_edit_done_and()],
  commands: [() => m.cat_commands_done(), () => m.cat_commands_done_then(), () => m.cat_commands_done_and()],
  code: [() => m.cat_code_done(), () => m.cat_code_done_then(), () => m.cat_code_done_and()],
  subagents: [() => m.cat_subagents_done(), () => m.cat_subagents_done_then(), () => m.cat_subagents_done_and()],
  waiting: [() => m.cat_waiting_done(), () => m.cat_waiting_done_then(), () => m.cat_waiting_done_and()],
  items: [() => m.cat_items_done(), () => m.cat_items_done_then(), () => m.cat_items_done_and()],
  memory: [() => m.cat_memory_done(), () => m.cat_memory_done_then(), () => m.cat_memory_done_and()],
  agent: [() => m.cat_agent_done(), () => m.cat_agent_done(), () => m.cat_agent_done()],
  tools: [() => m.cat_tools_done(), () => m.cat_tools_done_then(), () => m.cat_tools_done_and()],
};

const TOOL_TITLE: Record<string, () => string> = {
  bash: () => m.tool_bash(),
  read: () => m.tool_read(),
  rg: () => m.tool_rg(),
  write: () => m.tool_write(),
  edit: () => m.tool_edit(),
  codemode: () => m.tool_codemode(),
  task: () => m.tool_task(),
  agent_turn: () => m.tool_agent_turn(),
};

/** 组标题的文字：结束的按类别次数降序取前三（两类用"并"连、三类用逗号、多于三类末尾加"等"），在跑的写当前在跑的那一类。 */
export function groupTitle(seg: Extract<Segment, { kind: "steps" }>, live: boolean) {
  const summary = groupSummary(seg, live);
  if (live) return { text: LIVE[summary.categories[0]!](), detail: summary.detail, icon: summary.icon };
  const [a, b, c] = summary.categories.map((cat) => DONE[cat]);
  const text =
    !b ? a![0]()
    : !c ? m.cat_join_two({ a: a![0](), b: b[2]() })
    : summary.more ? m.cat_join_many({ a: a![0](), b: b[1](), c: c[1]() })
    : m.cat_join_three({ a: a![0](), b: b[1](), c: c[1]() });
  return { text, detail: undefined, icon: summary.icon };
}

/**
 * 过程组：组头是类别图标加活动摘要，悬停或展开时图标换成箭头；默认收起。展开后在对话里限高自己滚（`capped`），
 * 在执行步骤面板里不限高、跟着面板整块滚（见 `stepsListClass`）。
 */
export function StepsFold({
  seg,
  live,
  defaultOpen = false,
  capped = true,
}: {
  seg: Extract<Segment, { kind: "steps" }>;
  live: boolean;
  defaultOpen?: boolean;
  capped?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const failed = seg.steps.filter((x) => x.kind === "call" && callBad(x.call)).length;
  const title = groupTitle(seg, live);
  return (
    <div className="my-1">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="group/head flex min-h-7 w-full cursor-pointer items-center gap-2 text-left text-body text-faint hover:text-text focus-visible:text-text"
      >
        <span className="group-hover/head:hidden group-focus-visible/head:hidden group-aria-expanded/head:hidden">
          <Icon name={CATEGORY_ICON[title.icon]} />
        </span>
        <Icon name={open ? "chev-up" : "down"} className="hidden group-hover/head:block group-focus-visible/head:block group-aria-expanded/head:block" />
        {/* 标题、失败计数、细节一行排开：失败计数紧跟标题、不折行；有细节时挤不下只截细节（标题很短，不让它被截掉零点几像素出省略号），没细节时截标题 */}
        <span className={cn(title.detail ? "shrink-0 whitespace-nowrap" : "min-w-0 truncate", live && "text-shimmer")}>{title.text}</span>
        {failed > 0 && <span className="shrink-0 whitespace-nowrap text-negative">· {m.steps_failed({ count: failed })}</span>}
        {/* 细节换了（换了一个调用、来了新的思考）就淡入一次 */}
        {title.detail && <span key={title.detail} className={cn("min-w-0 truncate text-faint", live && "process-in")}>· {title.detail}</span>}
      </button>
      {open && (
        <div className={stepsListClass(capped)}>
          {seg.steps.map((step) => (
            <StepRow key={step.id} step={step} />
          ))}
        </div>
      )}
    </div>
  );
}

const stepHead =
  "flex min-h-7 w-full cursor-pointer items-center gap-2 text-left text-body text-faint hover:text-text";

function StepRow({ step }: { step: Step }) {
  const [open, setOpen] = useState(false);
  if (step.kind === "think") {
    return (
      <div>
        <button type="button" aria-expanded={open} onClick={() => setOpen((v) => !v)} className={stepHead}>
          <Icon name="think" />
          <Verb>{m.step_think()}</Verb>
          <span className="min-w-0 flex-1 truncate text-faint">{thinkPreview(step.text)}</span>
        </button>
        {open && <ThinkBody text={step.text} cut={step.cut} />}
      </div>
    );
  }
  const call = step.call;
  const busy = callBusy(call);
  const codemodeDescription =
    call.name === "codemode" && typeof call.args.description === "string" ? call.args.description.trim() : "";
  return (
    <div>
      <button type="button" aria-expanded={open} onClick={() => setOpen((v) => !v)} className={stepHead}>
        <Icon name={CATEGORY_ICON[categoryOf(call)]} />
        {codemodeDescription ? (
          <span className="min-w-0 flex-1 truncate text-text">{codemodeDescription}</span>
        ) : (
          <>
            <Verb>{(TOOL_TITLE[call.name] ?? (() => m.tool_generic()))()}</Verb>
            <span className="min-w-0 flex-1 truncate text-faint">{callDetail(call)}</span>
          </>
        )}
        <span className="shrink-0 text-small">
          {busy ? <Spinner small /> : callBad(call) ? <span className="text-negative">{call.status === "failed" ? m.call_failed() : m.call_uncertain()}</span> : null}
        </span>
      </button>
      {open && <CallCard call={call} />}
    </div>
  );
}

function Verb({ children }: { children: ReactNode }) {
  return <span className="shrink-0 after:ml-2 after:text-faint after:content-['·']">{children}</span>;
}

function nestedDetail(nc: NestedCallView): string {
  if (nc.args && typeof nc.args === "object" && !Array.isArray(nc.args)) {
    return callDetail({ name: nc.tool, args: nc.args as Record<string, unknown> });
  }
  if (typeof nc.args === "string" && nc.args.trim()) return nc.args.replace(/\s+/g, " ").trim();
  return nc.tool;
}

function NestedCallsList({ calls }: { calls: readonly NestedCallView[] }) {
  return (
    <ul className="m-0 list-none bg-surface p-0 shadow-[inset_0_1px_0_var(--color-rule)]">
      {calls.map((nc) => {
        const cat = categoryOf({ name: nc.tool, args: nc.args });
        const running = nc.state === "planned" || nc.state === "started";
        const bad = nc.state === "failed" || nc.state === "uncertain";
        const detail = nestedDetail(nc);
        const label = (TOOL_TITLE[nc.tool] ?? (() => nc.tool))();
        return (
          <li key={nc.id} className="border-t border-rule px-3.5 py-1.5 pl-7 first:border-t-0">
            <div className="flex items-center gap-2 text-small">
              <Icon name={CATEGORY_ICON[cat]} className="size-3.5 text-faint" />
              <span className={cn("font-mono text-muted", detail === nc.tool ? "min-w-0 truncate" : "shrink-0")}>{label}</span>
              {detail !== nc.tool && <span className="min-w-0 flex-1 truncate font-mono text-faint">{detail}</span>}
              <span className="ml-auto shrink-0 text-faint tabular-nums">
                {running ? (
                  <Spinner small />
                ) : bad ? (
                  <span className="text-negative">{nc.state === "failed" ? m.call_failed() : m.call_uncertain()}</span>
                ) : nc.elapsed_ms != null ? (
                  formatMs(nc.elapsed_ms)
                ) : null}
              </span>
            </div>
            {nc.error && <p className="mt-0.5 mb-0 pl-5.5 text-small leading-4.5 break-words text-negative">{nc.error}</p>}
          </li>
        );
      })}
    </ul>
  );
}

/** 展开的一次调用：命令（可复制）在上，codemode 脚本默认折叠、下面列子调用与输出；"查看"跳到轨迹里这一条。 */
/** lean 页里截短的正文正在取 / 没取到：截短的先照样显示，下面一行灰字说明。 */
function FullTextState({ loading, failed, className }: { loading: boolean; failed: boolean; className?: string }) {
  if (!loading && !failed) return null;
  return <p className={cn("m-0 text-small text-faint", className)}>{failed ? m.lean_full_failed() : m.lean_loading_full()}</p>;
}

/** 展开的推理：lean 页里截短了（`cut` 是那条 `message.assistant`）就按需取全文。 */
function ThinkBody({ text, cut }: { text: string; cut?: string }) {
  const { session } = useConversation();
  const full = useFullEvent(session, cut);
  const shown = (full.data && thinkingOf(payload<AssistantPayload>(full.data).provider_blocks)) || text;
  return (
    <div className="mb-1 ml-6">
      <Markdown text={shown} className="compact text-muted" />
      {cut && <FullTextState loading={full.isPending} failed={full.isError} className="mt-1" />}
    </div>
  );
}

function CallCard({ call }: { call: Call }) {
  const { inspect, session } = useConversation();
  const [scriptOpen, setScriptOpen] = useState(false);
  // lean 页里截短的参数（codemode 脚本、长命令）与输出预览：卡片展开时按需取全文
  const fullPlan = useFullEvent(session, call.argsCut ? call.planEvent : undefined);
  const fullResult = useFullEvent(session, call.previewCut ? call.resultEvent : undefined);
  const args = fullArguments(fullPlan.data, call.id) ?? call.args;
  const preview = (fullResult.data && payload<ToolResultPayload>(fullResult.data).preview) || call.preview;
  const fetching = (call.argsCut && fullPlan.isPending) || (call.previewCut && fullResult.isPending);
  const fetchFailed = (call.argsCut && fullPlan.isError) || (call.previewCut && fullResult.isError);
  const isCodemode = call.name === "codemode";
  const command =
    call.name === "bash" ? String(args.command ?? "")
    : isCodemode ? String(args.code ?? args.script ?? "")
    : call.name === "agent_turn" ? agentOf(args)
    : JSON.stringify(args, null, 2);
  const lines = (preview ?? "").split("\n");
  const meta = [lines.shift()?.replace(/^\[|\]$/g, "")];
  if (/^exit=/.test(lines[0] ?? "")) meta.push(lines.shift());
  const output = lines.join("\n").replace(/^\n+/, "").trimEnd();
  const busy = callBusy(call);
  const nested = call.nested ?? [];
  const pad = "px-3.5 pl-7";
  return (
    <>
      <div className="mt-0.5 mb-1.5 ml-6 overflow-hidden rounded-control bg-raised max-[600px]:ml-0">
        {isCodemode ? (
          <div className="flex items-center gap-2.5 py-1.5 pr-1.5 pl-3">
            <span
              aria-hidden="true"
              className={cn("size-1.5 shrink-0 rounded-full bg-control", busy && "animate-breathe bg-accent", callBad(call) && "bg-negative")}
            />
            <button
              type="button"
              aria-expanded={scriptOpen}
              onClick={() => setScriptOpen((v) => !v)}
              className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left text-small text-faint hover:text-text"
            >
              <Icon name={scriptOpen ? "chev-up" : "down"} className="size-3.5 shrink-0" />
              <span>{scriptOpen ? m.call_hide_script() : m.call_show_script()}</span>
            </button>
            <CopyButton text={command} label={m.call_copy_command()} />
          </div>
        ) : (
          <div className="grid grid-cols-[6px_auto_minmax(0,1fr)_26px] items-start gap-2.5 py-2 pr-1.5 pl-3">
            <span
              aria-hidden="true"
              className={cn("mt-[7px] size-1.5 rounded-full bg-control", busy && "animate-breathe bg-accent", callBad(call) && "bg-negative")}
            />
            <span className="font-mono text-small leading-5 text-faint">{call.name}</span>
            <pre className="m-0 max-h-40 overflow-auto font-mono text-small leading-5 break-words whitespace-pre-wrap text-text">{command}</pre>
            <CopyButton text={command} label={m.call_copy_command()} />
          </div>
        )}
        {isCodemode && scriptOpen && (
          <pre className={cn("m-0 max-h-60 overflow-auto py-2 pr-3 font-mono text-small leading-5 break-words whitespace-pre-wrap text-text shadow-[inset_0_1px_0_var(--color-rule)]", pad)}>
            {command}
          </pre>
        )}
        {nested.length > 0 && <NestedCallsList calls={nested} />}
        {output ? (
          <pre className={cn("m-0 max-h-70 overflow-auto bg-surface py-2.5 font-mono text-small leading-5 break-words whitespace-pre-wrap text-muted shadow-[inset_0_1px_0_var(--color-rule)]", pad)}>
            {output}
          </pre>
        ) : (
          busy && nested.length === 0 && <p className={cn("m-0 py-1.5 pb-2 text-small leading-[18px] text-faint", pad)}>{m.call_no_output()}</p>
        )}
        {preview && (
          <p className={cn("m-0 py-1.5 pb-2 text-small leading-[18px] text-faint shadow-[inset_0_1px_0_var(--color-rule)]", pad)}>
            {meta.filter(Boolean).join(" · ")}
          </p>
        )}
        <FullTextState loading={!!fetching} failed={!!fetchFailed} className={cn("pb-2", pad)} />
      </div>
      {call.resultEvent && (
        <button
          type="button"
          onClick={() => inspect(call.resultEvent!)}
          className="mb-1.5 ml-6 inline-flex h-6.5 cursor-pointer items-center gap-1 rounded-full px-2.5 text-small text-muted shadow-ring hover:bg-hover-on-white hover:text-text max-[600px]:ml-0"
        >
          <Icon name="code" className="size-[13px]" />
          {m.call_inspect()}
        </button>
      )}
    </>
  );
}

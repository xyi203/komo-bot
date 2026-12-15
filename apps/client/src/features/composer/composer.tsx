import { useLayoutEffect, useRef, useState, type ClipboardEvent, type DragEvent, type FormEvent, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { ImageZoom } from "@/components/image-zoom";
import { Spinner } from "@/components/spinner";
import { DropdownMenu, DropdownMenuContent, DropdownMenuLabel, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { pctOf, pctText, type ContextView } from "./context-usage";
import { formatTokens } from "@/lib/format";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { useDraftText } from "./draft";
import { composerExpanded } from "./expanded";
import { useModelChoice } from "./model-choice";
import { useAttachments, type Draft } from "./use-attachments";
import type { SendOptions } from "./use-send";

/** 上下文占用到这个比例（%）就在输入框旁出小提示。 */
const CONTEXT_WARN = 80;

/** 两态切换的高度过渡（DESIGN.md 动效：指数缓出；`prefers-reduced-motion` 下不动）。 */
const MORPH_MS = 180;

/**
 * 输入框（docs/web.md §5，2026-12-15 起两态，见 `expanded.ts`）：
 * - 窄屏没聚焦、没内容时是一行胶囊：左「+」、居中的占位、右边发送（在跑时是停止）；
 * - 聚焦或有内容时（桌面一直是）长成两行卡片：上面多行文字（随内容长高，到上限在框里滚），
 *   下面工具行：「+」、模型胶囊（`model`，原来在对话顶栏）、上下文圆环与本轮已花、发送 / 停止。
 * 上下文：桌面在圆环旁写全「上下文 12%（24k / 200k）· $0.12」；窄屏只留圆环，点开（或悬停）看同一句；到 80% 变提醒色，
 * 窄屏胶囊态也露出圆环，提醒不丢。图片与文件可粘贴或拖进来：先传给 Gateway，发送时把每个附件的那行说明拼在文字前面。
 * 有 Run 在跑时发送就是插话。没发出去的文字和附件按会话留着（`draft.ts`、`use-attachments.ts`）。
 * 两态共用同一组元素（只换 grid 区域），切换时文字框不重新挂载，焦点与输入法不丢。
 */
export function Composer({
  sessionId,
  main,
  context,
  model,
  disabled,
  archived,
  busy = false,
  onStop,
  onSend,
  spent,
}: {
  sessionId: string;
  /** 主对话：加号只有添加附件，模型不在这里选（去设置改默认模型）。 */
  main: boolean;
  context: ContextView;
  /** 工具行里的模型胶囊（`ModelChip`）。 */
  model?: ReactNode;
  disabled: boolean;
  archived: boolean;
  /** 这段对话有 Run 在跑：框里没东西时发送键换成停止（有字照样发，算插话）。 */
  busy?: boolean;
  onStop?: () => void;
  onSend: (text: string, options: SendOptions) => void;
  /** 这一轮已花（已格式化）；没配价格不给。 */
  spent?: string;
}) {
  const [text, setText] = useDraftText(sessionId);
  const area = useRef<HTMLTextAreaElement>(null);
  const form = useRef<HTMLFormElement>(null);
  useLayoutEffect(() => {
    if (!disabled && window.location.hash === "#composer-input") area.current?.focus();
  }, [disabled]);
  const picker = useRef<HTMLInputElement>(null);
  const { drafts, add, remove, clear } = useAttachments(sessionId);
  // 带着草稿挂上来时按内容撑开高度（平时在 onChange 里撑）
  useLayoutEffect(() => {
    const el = area.current;
    if (!el || !el.value) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, []);
  const { defaultModel, current, effort } = useModelChoice();
  const narrow = useNarrow();
  const [focused, setFocused] = useState(false);
  const expanded = composerExpanded({ narrow, focused, text, attachments: drafts.length });
  const canSend = !disabled && (!!text.trim() || drafts.length > 0);
  const showContext = context.total > 0;
  const warn = context.measured && context.win > 0 && pctOf(context.total, context.win) >= CONTEXT_WARN;
  const usage = showContext ? (warn ? m.composer_ctx_hint({ pct: pctText(context.total, context.win) }) : ringLabel(context)) : "";
  const usageLine = [usage, spent].filter(Boolean).join(" · ");

  // 两态切换：量出前后高度，用一段短过渡接上，别跳
  const last = useRef<{ expanded: boolean; height: number } | null>(null);
  useLayoutEffect(() => {
    const el = form.current;
    if (!el) return;
    const height = el.offsetHeight;
    const before = last.current;
    last.current = { expanded, height };
    if (!before || before.expanded === expanded || before.height === height) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches || typeof el.animate !== "function") return;
    el.style.overflow = "hidden";
    const animation = el.animate([{ height: `${before.height}px` }, { height: `${height}px` }], { duration: MORPH_MS, easing: "cubic-bezier(0.16, 1, 0.3, 1)" });
    const done = () => {
      el.style.overflow = "";
    };
    animation.onfinish = done;
    animation.oncancel = done;
  });

  // 焦点离开整块（文字框、按钮、模型菜单、用量菜单都算）才收回胶囊；菜单开着时焦点在 portal 里的 [role=menu]
  const onBlur = () => {
    window.setTimeout(() => {
      const active = document.activeElement;
      if (active && (form.current?.contains(active) || active.closest('[role="menu"]'))) return;
      setFocused(false);
    }, 120);
  };
  // 文字框聚焦时点按钮不抢焦点：手机上键盘不收起、布局不在手指下面跳；桌面上焦点也留在文字框里
  const keepFocus = (event: MouseEvent) => {
    if (document.activeElement === area.current) event.preventDefault();
  };

  const submit = (event?: FormEvent) => {
    event?.preventDefault();
    if (disabled || (!text.trim() && drafts.length === 0)) return;
    if (drafts.some((d) => d.state === "uploading")) return showToast(m.composer_attach_wait());
    if (drafts.some((d) => d.state === "failed")) return showToast(m.composer_attach_blocked());
    // 说明在前、用户的话在后
    const body = [...drafts.map((d) => d.note ?? ""), text.trim() ? text : ""].filter(Boolean).join("\n");
    onSend(body, main ? {} : {
      // 选的就是默认模型时不带 model，让 Gateway 用当前快照的主模型
      ...(current && current.id !== defaultModel?.id ? { model: current.id } : {}),
      ...(effort ? { effort } : {}),
    });
    setText("");
    clear();
    if (area.current) area.current.style.height = "auto";
  };
  // 剪贴板里有文件（截图、从访达复制的文件）就当附件收下；只有文字照常粘贴
  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = [...event.clipboardData.files];
    if (!files.length || disabled) return;
    event.preventDefault();
    add(files);
  };
  const onDrop = (event: DragEvent<HTMLFormElement>) => {
    const files = [...event.dataTransfer.files];
    if (!files.length) return;
    event.preventDefault();
    if (!disabled) add(files);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      submit();
    }
  };
  const sendClass =
    "relative grid size-8 shrink-0 cursor-pointer place-items-center justify-self-end rounded-full bg-primary text-white transition-[transform,opacity] hover:opacity-90 active:scale-95 max-[600px]:m-1.5 narrow:after:absolute narrow:after:-inset-1.5";
  const fadeIn = "animate-[fade-in_180ms_cubic-bezier(0.16,1,0.3,1)]";

  return (
    <div className="shrink-0 px-8 pb-3 max-[600px]:px-3 narrow:pb-[max(0.5rem,var(--safe-bottom))]">
      <form
        ref={form}
        data-composer={expanded ? "card" : "pill"}
        onSubmit={submit}
        onFocus={() => setFocused(true)}
        onBlur={onBlur}
        onDragOver={(event) => event.dataTransfer.types.includes("Files") && event.preventDefault()}
        onDrop={onDrop}
        className={cn(
          "mx-auto max-w-180 shadow-[0_0_0_1px_var(--color-border),0_4px_16px_rgb(0_0_0/0.04)] transition-[box-shadow,border-radius] focus-within:shadow-[0_0_0_1px_var(--color-control),0_4px_16px_rgb(0_0_0/0.06)]",
          expanded ? "rounded-[24px] p-2" : "rounded-[28px] p-1",
          disabled ? "bg-raised" : "bg-white",
        )}
      >
        {drafts.length > 0 && <DraftList drafts={drafts} onRemove={remove} />}
        <div
          className={cn("grid items-center", expanded ? "grid-cols-[auto_auto_minmax(0,1fr)_auto_auto]" : "grid-cols-[auto_minmax(0,1fr)_auto_auto]")}
          style={{ gridTemplateAreas: expanded ? '"text text text text text" "plus model gap meta send"' : '"plus text meta send"' }}
        >
          <input
            ref={picker}
            type="file"
            multiple
            hidden
            onChange={(event) => {
              add([...(event.target.files ?? [])]);
              event.target.value = "";
            }}
          />
          <button
            type="button"
            aria-label={m.composer_attach()}
            title={m.composer_attach()}
            disabled={disabled}
            onMouseDown={keepFocus}
            onClick={() => picker.current?.click()}
            className={plusClass}
            style={{ gridArea: "plus" }}
          >
            <Icon name="plus" />
          </button>
          <label className="sr-only" htmlFor="composer-input">
            {m.composer_label()}
          </label>
          <textarea
            id="composer-input"
            ref={area}
            rows={1}
            value={text}
            disabled={disabled}
            placeholder={archived ? m.composer_archived() : m.chat_message()}
            onChange={(event) => {
              setText(event.target.value);
              event.target.style.height = "auto";
              event.target.style.height = `${event.target.scrollHeight}px`;
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
            style={{ gridArea: "text" }}
            className={cn(
              "max-h-60 min-h-8 min-w-0 resize-none bg-transparent text-read leading-5 text-text outline-none placeholder:text-faint narrow:max-h-[calc(var(--app-height,100dvh)*0.35)] narrow:text-[16px]",
              expanded ? "px-2.5 pt-1.5 pb-2 max-[600px]:pt-2.5" : "px-1 py-1.5 text-center max-[600px]:min-h-11 max-[600px]:py-3",
            )}
          />
          {expanded && model && (
            <div className={cn("flex min-w-0 items-center pl-1", narrow && fadeIn)} style={{ gridArea: "model" }}>
              {model}
            </div>
          )}
          {(showContext || spent) &&
            (expanded || warn ? (
              <div role="status" className={cn("flex min-w-0 items-center justify-end", expanded && narrow && fadeIn)} style={{ gridArea: "meta" }}>
                <UsageMeta context={context} line={usageLine} warn={warn} showContext={showContext} onMouseDown={keepFocus} />
              </div>
            ) : (
              <span role="status" className="sr-only">
                {usageLine}
              </span>
            ))}
          {busy && onStop && !text.trim() && drafts.length === 0 ? (
            <button type="button" aria-label={m.composer_stop()} title={m.composer_stop()} onMouseDown={keepFocus} onClick={onStop} style={{ gridArea: "send" }} className={sendClass}>
              <span aria-hidden="true" className="size-2.5 rounded-[2px] bg-current" />
            </button>
          ) : (
            <button
              type="submit"
              aria-label={m.composer_send()}
              title={m.composer_send()}
              disabled={!canSend}
              onMouseDown={keepFocus}
              style={{ gridArea: "send" }}
              className={cn(sendClass, !canSend && "cursor-not-allowed opacity-35")}
            >
              <Icon name="arrow-up" />
            </button>
          )}
        </div>
      </form>
    </div>
  );
}

/**
 * 工具行右边的上下文用量：圆环 + 一句话（「上下文 12%（24k / 200k）· $0.12」）。宽屏整句写出来；
 * 窄屏只留圆环，点开是一个小菜单写同一句（悬停也有 title），信息不丢。
 */
function UsageMeta({
  context,
  line,
  warn,
  showContext,
  onMouseDown,
}: {
  context: ContextView;
  line: string;
  warn: boolean;
  showContext: boolean;
  onMouseDown: (event: MouseEvent) => void;
}) {
  const tone = warn ? "text-pill-wait-ink" : "text-muted";
  return (
    <>
      <span className={cn("flex min-w-0 items-center gap-1.5 px-2 text-small tabular-nums narrow:hidden", tone)} title={line}>
        {showContext && <ContextRing context={context} />}
        <span className="min-w-0 truncate">{line}</span>
      </span>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            aria-label={line}
            title={line}
            onMouseDown={onMouseDown}
            className={cn(
              "relative hidden size-8 shrink-0 cursor-pointer place-items-center rounded-full transition-colors hover:bg-hover-on-white narrow:grid narrow:after:absolute narrow:after:-inset-1",
              tone,
            )}
          >
            {showContext ? <ContextRing context={context} /> : <span className="text-small tabular-nums">$</span>}
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" side="top" sideOffset={8}>
          <DropdownMenuLabel className={cn("max-w-[calc(100vw-48px)] text-label font-normal tabular-nums", tone)}>{line}</DropdownMenuLabel>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  );
}

/** 框里待发的附件：图片是方形缩略图（点开看大图），其他文件是带文件名的标签；传着的半透明，传失败的标红（悬停看原因）。 */
function DraftList({ drafts, onRemove }: { drafts: readonly Draft[]; onRemove: (id: string) => void }) {
  return (
    <ul className="flex flex-wrap gap-2 px-1.5 pt-1.5 pb-2">
      {drafts.map((d) => {
        const hint =
          d.state === "failed" ? m.composer_attach_failed({ name: d.name, message: d.error ?? "" }) : d.state === "uploading" ? m.composer_attach_uploading({ name: d.name }) : d.name;
        return (
          <li
            key={d.id}
            title={hint}
            className={cn(
              "group/draft relative rounded-inner bg-raised",
              d.state === "uploading" && "opacity-60",
              d.state === "failed" && "outline-2 outline-negative -outline-offset-2",
            )}
          >
            {d.preview ? (
              <ImageZoom src={d.preview} name={d.name} className="rounded-inner">
                <img src={d.preview} alt={d.name} className="size-16 rounded-inner object-cover" />
              </ImageZoom>
            ) : (
              <span className="flex h-16 max-w-48 items-center gap-1.5 px-3 text-label text-text">
                <Icon name="file" className="size-3.5 shrink-0 text-muted" />
                <span className="truncate">{d.name}</span>
              </span>
            )}
            {d.state === "uploading" && (
              <span className="pointer-events-none absolute inset-0 grid place-items-center">
                <Spinner small />
              </span>
            )}
            <button
              type="button"
              aria-label={m.composer_attach_remove({ name: d.name })}
              onClick={() => onRemove(d.id)}
              className="absolute -top-1.5 -right-1.5 grid size-5 cursor-pointer place-items-center rounded-full bg-primary text-white shadow-ring [@media(hover:hover)]:opacity-0 [@media(hover:hover)]:transition-opacity group-hover/draft:opacity-100 focus-visible:opacity-100"
            >
              <Icon name="x" className="size-3" />
            </button>
          </li>
        );
      })}
    </ul>
  );
}

const plusClass =
  "relative grid size-8 shrink-0 cursor-pointer place-items-center rounded-full bg-raised text-text transition-colors hover:bg-active disabled:cursor-not-allowed disabled:opacity-35 max-[600px]:m-1.5 narrow:after:absolute narrow:after:-inset-1.5";

/** 上下文占用的一句话：`上下文 12%（24k / 200k）`；还没请求过模型时写明。 */
function ringLabel({ total, win, measured }: ContextView): string {
  if (!total) return m.composer_ring_none();
  const label = m.composer_ring({ pct: win ? pctText(total, win) : "—", used: formatTokens(total), win: win ? formatTokens(win) : "?" });
  return measured ? label : m.context_estimate({ value: label });
}

/** 上下文环：当前用量 ÷ 模型窗口。 */
function ContextRing({ context }: { context: ContextView }) {
  const { total: used, win } = context;
  const pct = win && used ? Math.min(100, pctOf(used, win)) : 0;
  const r = 6;
  const len = 2 * Math.PI * r;
  return (
    <svg viewBox="0 0 16 16" aria-hidden="true" className="size-4 shrink-0 -rotate-90 fill-none [&_circle]:stroke-[2.2]">
      <circle cx="8" cy="8" r={r} className="stroke-active" />
      <circle cx="8" cy="8" r={r} strokeLinecap="round" className={pct >= CONTEXT_WARN ? "stroke-wait-dot" : "stroke-muted"} strokeDasharray={`${(len * pct) / 100} ${len}`} />
    </svg>
  );
}

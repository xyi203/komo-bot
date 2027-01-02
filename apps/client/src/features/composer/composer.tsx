import { useLayoutEffect, useRef, useState, type ClipboardEvent, type DragEvent, type FormEvent, type KeyboardEvent, type MouseEvent } from "react";
import { Icon } from "@/components/icon";
import { ImageZoom } from "@/components/image-zoom";
import { Spinner } from "@/components/spinner";
import { IconButton } from "@/components/ui/icon-button";
import { setQuote, useQuote, withQuote } from "@/features/conversation/quote";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { useDraftText } from "./draft";
import { composerExpanded } from "./expanded";
import { useAttachments, type Draft } from "./use-attachments";
import type { SendOptions } from "./use-send";

/** 一行字时文字框最高这么多（行高加内边距，窄屏 44），再高就是换行了。 */
const ONE_LINE = 46;

/** 两态切换的高度过渡（DESIGN.md 动效：指数缓出；`prefers-reduced-motion` 下不动）。 */
const MORPH_MS = 180;

/**
 * 输入框（docs/web.md §5，2026-12-15 起两态，见 `expanded.ts`）：
 * - 窄屏没聚焦、没内容时是一行胶囊：左「+」、居中的占位、右边发送（在跑时是停止）；
 * - 聚焦或有内容时（桌面一直是）长成两行卡片：上面多行文字（随内容长高，到上限在框里滚），
 *   下面工具行：左边「+」，右边发送 / 停止。
 * 图片与文件可粘贴或拖进来：先传给 Gateway，发送时把每个附件的那行说明拼在文字前面。
 * 有 Run 在跑时发送就是插话。没发出去的文字和附件按会话留着（`draft.ts`、`use-attachments.ts`）。
 * 两态共用同一组元素（只换 grid 区域），切换时文字框不重新挂载，焦点与输入法不丢。
 */
export function Composer({
  sessionId,
  to,
  placeholder,
  disabled,
  archived,
  busy = false,
  onStop,
  onSend,
}: {
  sessionId: string;
  /** 主对话里在跟谁说话，写进占位；支线、任务不写。 */
  to?: string;
  /** 换掉「和某某说话」的占位（输入框在答提问时）；归档的占位仍优先。 */
  placeholder?: string;
  disabled: boolean;
  archived: boolean;
  /** 这段对话有 Run 在跑：框里没东西时发送键换成停止（有字照样发，算插话）。 */
  busy?: boolean;
  onStop?: () => void;
  onSend: (text: string, options: SendOptions) => void;
}) {
  const [text, setText] = useDraftText(sessionId);
  const area = useRef<HTMLTextAreaElement>(null);
  const form = useRef<HTMLFormElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const { drafts, add, remove, clear } = useAttachments(sessionId);
  // 带着草稿挂上来时按内容撑开高度（平时在 onChange 里撑）
  useLayoutEffect(() => {
    const el = area.current;
    if (!el || !el.value) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
    setWraps(el.scrollHeight > ONE_LINE);
  }, []);
  // 点了某条消息的「回复」：框顶上挂着引用
  const quote = useQuote(sessionId);
  const narrow = useNarrow();
  const [focused, setFocused] = useState(false);
  const [wraps, setWraps] = useState(false);
  const expanded = composerExpanded({ narrow, focused, text, wraps, attachments: drafts.length });
  const canSend = !disabled && (!!text.trim() || drafts.length > 0);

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

  // 焦点离开整块（文字框、按钮都算）才收回胶囊
  const onBlur = () => {
    window.setTimeout(() => {
      const active = document.activeElement;
      if (active && form.current?.contains(active)) return;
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
    // 说明在前、用户的话在后；引用的那句拼在话前面
    const words = quote && text.trim() ? withQuote(quote, text) : text.trim() ? text : "";
    const body = [...drafts.map((d) => d.note ?? ""), words].filter(Boolean).join("\n");
    onSend(body, { attached: drafts.length > 0 || !!quote });
    setQuote(sessionId, null);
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
    "relative grid size-8 shrink-0 cursor-pointer place-items-center justify-self-end rounded-full bg-primary text-on-primary transition-[transform,opacity] hover:opacity-90 active:scale-95 max-[600px]:m-1.5 narrow:after:absolute narrow:after:-inset-1.5";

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
          "mx-auto max-w-180 shadow-[0_0_0_1px_var(--color-ring-strong),0_2px_10px_rgb(0_0_0/0.03)] transition-[box-shadow,border-radius] focus-within:shadow-[0_0_0_1px_var(--color-ring-strong),0_2px_12px_rgb(0_0_0/0.05)]",
          expanded ? "rounded-[24px] p-2" : "rounded-[28px] p-2 max-[600px]:p-1",
          disabled ? "bg-raised" : "bg-float",
        )}
      >
        {quote && (
          <div className="mb-1 flex items-center gap-2 rounded-inner bg-raised py-1 pr-1 pl-3 text-label text-muted">
            <Icon name="reply" className="size-3.5" />
            <span className="min-w-0 flex-1 truncate">{quote}</span>
            <IconButton name="x" size="sm" label={m.composer_quote_remove()} onClick={() => setQuote(sessionId, null)} />
          </div>
        )}
        {drafts.length > 0 && <DraftList drafts={drafts} onRemove={remove} />}
        <div
          className={cn("grid grid-cols-[auto_minmax(0,1fr)_auto] items-center", !expanded && !narrow && "gap-x-1")}
          style={{ gridTemplateAreas: expanded ? '"text text text" "plus . send"' : '"plus text send"' }}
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
            {to ? m.composer_talk_to({ name: to }) : m.chat_message()}
          </label>
          <textarea
            id="composer-input"
            ref={area}
            rows={1}
            value={text}
            disabled={disabled}
            placeholder={archived ? m.composer_archived() : (placeholder ?? (to ? m.composer_talk_to({ name: to }) : m.chat_message()))}
            onChange={(event) => {
              setText(event.target.value);
              event.target.style.height = "auto";
              event.target.style.height = `${event.target.scrollHeight}px`;
              // 只往上变：卡片里一行更宽，按那时的高度收回会来回跳；清空时自然收回
              if (!event.target.value) setWraps(false);
              else if (event.target.scrollHeight > ONE_LINE) setWraps(true);
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
            style={{ gridArea: "text" }}
            className={cn(
              "max-h-60 min-h-8 min-w-0 resize-none bg-transparent text-read leading-5 text-text outline-none placeholder:text-faint narrow:max-h-[calc(var(--app-height,100dvh)*0.35)] narrow:text-[16px]",
              expanded ? "px-2.5 pt-1.5 pb-2 max-[600px]:pt-2.5" : "px-1.5 py-1.5 max-[600px]:min-h-11 max-[600px]:py-3",
            )}
          />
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
              className="absolute -top-1.5 -right-1.5 grid size-5 cursor-pointer place-items-center rounded-full bg-primary text-on-primary shadow-ring [@media(hover:hover)]:opacity-0 [@media(hover:hover)]:transition-opacity group-hover/draft:opacity-100 focus-visible:opacity-100"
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
  "relative grid size-8 shrink-0 cursor-pointer place-items-center rounded-full text-muted transition-colors hover:bg-active hover:text-text disabled:cursor-not-allowed disabled:opacity-35 max-[600px]:m-1.5 narrow:after:absolute narrow:after:-inset-1.5";

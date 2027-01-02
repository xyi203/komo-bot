import * as Dialog from "@radix-ui/react-dialog";
import { type CSSProperties, type ReactNode, type TouchEvent, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Icon, type IconName } from "@/components/icon";
import { haptic } from "@/lib/haptic";
import { NARROW_QUERY } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { useSessionId } from "./context";
import type { Message, ReactionState } from "./message-tools";
import { startReply } from "./quote";
import { EMOJIS, MORE_EMOJIS } from "./reactions";
import { canSpeak, toggleSpeech, useSpeaking } from "./speech";

const HOLD_MS = 400;
const SLOP = 10;

/** 气泡上按住时不选字、不弹系统的链接预览，留给长按菜单。 */
export const pressable = "narrow:[@media(pointer:coarse)]:select-none narrow:[@media(pointer:coarse)]:[-webkit-touch-callout:none]";

/** 被按住的气泡：此刻的位置，和它的颜色——用户气泡跟着 bot 换色，颜色设在对话区里，外面这一层取不到。 */
interface Pressed {
  rect: DOMRect;
  look: CSSProperties;
}

/** 窄屏上手指按住气泡不动：震一下，记下气泡（`at`），由 `MessagePress` 画菜单。 */
export function usePress() {
  const [at, setAt] = useState<Pressed | null>(null);
  const hold = useRef<{ timer: number; x: number; y: number; fired: boolean }>(undefined);
  const cancel = () => window.clearTimeout(hold.current?.timer);
  const handlers = {
    onTouchStart(event: TouchEvent<HTMLElement>) {
      cancel();
      hold.current = undefined;
      const touch = event.touches[0];
      if (!touch || event.touches.length > 1 || !window.matchMedia(NARROW_QUERY).matches) return;
      const bubble = event.currentTarget;
      const timer = window.setTimeout(() => {
        hold.current!.fired = true;
        haptic();
        (document.activeElement as HTMLElement | null)?.blur();
        const { backgroundColor, color, boxShadow } = getComputedStyle(bubble);
        setAt({ rect: bubble.getBoundingClientRect(), look: { backgroundColor, color, boxShadow } });
      }, HOLD_MS);
      hold.current = { timer, x: touch.clientX, y: touch.clientY, fired: false };
    },
    onTouchMove(event: TouchEvent) {
      const touch = event.touches[0];
      if (hold.current && touch && Math.hypot(touch.clientX - hold.current.x, touch.clientY - hold.current.y) > SLOP) cancel();
    },
    onTouchEnd(event: TouchEvent) {
      cancel();
      // 不拦的话，松手会在刚出来的菜单上补一次点击
      if (!hold.current?.fired) return;
      event.preventDefault();
      event.stopPropagation();
    },
    onTouchCancel: cancel,
    onContextMenu(event: { preventDefault(): void }) {
      if (hold.current) event.preventDefault();
    },
  };
  return { at, handlers, close: () => setAt(null) };
}

/**
 * 长按气泡出来的一层，照 Grok Bot 的手机端：后面虚化，气泡留在原处，上面一排表情，下面是菜单。放不下时整组挪进屏幕，气泡太长就截短。
 * 「选择文字」只留气泡，里面的字可以选。
 */
export function MessagePress({ message, reactions, press, className, children }: { message: Message; reactions: ReactionState; press: ReturnType<typeof usePress>; className: string; children: ReactNode }) {
  return (
    <Dialog.Root open={!!press.at} onOpenChange={(open) => !open && press.close()}>
      {press.at && <PressLayer message={message} reactions={reactions} at={press.at} close={press.close} className={className} bubble={children} />}
    </Dialog.Root>
  );
}

function PressLayer({ message, reactions, at, close, className, bubble }: { message: Message; reactions: ReactionState; at: Pressed; close: () => void; className: string; bubble: ReactNode }) {
  const { event, text, mine, run } = message;
  const session = useSessionId();
  const speaking = useSpeaking(event);
  const [more, setMore] = useState(false);
  const [selecting, setSelecting] = useState(false);
  const layer = useRef<HTMLDivElement>(null);
  const group = useRef<HTMLDivElement>(null);
  const said = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const place = () => {
      const [outer, inner, own] = [layer.current, group.current, said.current];
      if (!outer || !inner || !own) return;
      const style = getComputedStyle(outer);
      const top = outer.getBoundingClientRect().top + Number.parseFloat(style.paddingTop);
      const room = outer.clientHeight - Number.parseFloat(style.paddingTop) - Number.parseFloat(style.paddingBottom) - inner.offsetHeight;
      inner.style.marginTop = `${Math.max(0, Math.min(at.rect.top - top - own.offsetTop, room))}px`;
    };
    place();
    // 键盘收起、点开更多表情时高度会变
    const observer = new ResizeObserver(place);
    observer.observe(layer.current!);
    observer.observe(group.current!);
    return () => observer.disconnect();
  }, [at]);
  useLayoutEffect(() => {
    if (selecting) window.getSelection()?.selectAllChildren(said.current!);
  }, [selecting]);

  const react = (emoji: string) => {
    reactions.toggle(emoji);
    close();
  };
  const emojiButton = (emoji: string) => (
    <button
      key={emoji}
      type="button"
      aria-label={reactions.emojis.includes(emoji) ? m.message_unreact({ emoji }) : m.message_react_with({ emoji })}
      onClick={() => react(emoji)}
      className={cn("grid size-10.5 shrink-0 cursor-pointer place-items-center rounded-full text-[25px] leading-none active:bg-active", reactions.emojis.includes(emoji) && "bg-active")}
    >
      {emoji}
    </button>
  );
  const item = (icon: IconName, label: string, onSelect: () => void, keep = false) => (
    <button
      type="button"
      onClick={() => {
        // 先关掉这一层：它开着时焦点出不去，「回复」就进不了输入框
        if (!keep) flushSync(close);
        onSelect();
      }}
      className="flex h-11.5 w-full cursor-pointer items-center gap-3.5 rounded-2xl px-3.5 text-left text-read text-text active:bg-active"
    >
      <Icon name={icon} className="size-4.5" />
      {label}
    </button>
  );
  const float = "shrink-0 bg-card shadow-[0_0_0_1px_var(--color-ring-strong),0_8px_24px_rgb(0_0_0/0.12)] motion-safe:animate-[press-in_220ms_var(--ease-out-expo)]";
  const origin = mine ? "origin-right" : "origin-left";
  return (
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-40 bg-surface/70 backdrop-blur-xl select-none motion-safe:animate-[fade-in_180ms_ease]" />
      <Dialog.Content
        ref={layer}
        aria-describedby={undefined}
        onOpenAutoFocus={(e) => e.preventDefault()}
        onCloseAutoFocus={(e) => e.preventDefault()}
        onTouchStart={(e) => e.stopPropagation()}
        onClick={(e) => (e.target === e.currentTarget || e.target === group.current) && close()}
        className="fixed inset-x-0 top-[var(--app-top,0px)] z-45 h-[var(--app-height,100dvh)] overflow-hidden px-4 pt-[max(0.75rem,env(safe-area-inset-top))] pb-[max(0.75rem,env(safe-area-inset-bottom))] outline-none select-none [-webkit-touch-callout:none]"
      >
        <Dialog.Title className="sr-only">{m.message_actions()}</Dialog.Title>
        <div ref={group} className={cn("relative flex max-h-full flex-col gap-2.5", mine ? "items-end" : "items-start")}>
          {!selecting && (
            <div className={cn(float, origin, "max-w-full p-1", more ? "grid max-h-56 w-full grid-cols-8 justify-items-center overflow-y-auto rounded-[22px]" : "flex rounded-full")}>
              {EMOJIS.map(emojiButton)}
              {more ? (
                MORE_EMOJIS.map(emojiButton)
              ) : (
                <button type="button" aria-label={m.message_more_emoji()} onClick={() => setMore(true)} className="grid size-10.5 shrink-0 cursor-pointer place-items-center rounded-full text-muted active:bg-active">
                  <Icon name="smile-plus" className="size-5.5" />
                </button>
              )}
            </div>
          )}
          <div
            ref={said}
            style={{ ...at.look, width: at.rect.width, minHeight: Math.min(at.rect.height, 64) }}
            className={cn(className, "max-w-full", selecting ? "overflow-y-auto overscroll-contain select-text [-webkit-touch-callout:default]" : "pointer-events-none overflow-hidden")}
          >
            {bubble}
          </div>
          {!selecting && (
            <div className={cn(float, origin, "w-60 rounded-[22px] p-1.5")}>
              {session && item("reply", m.message_reply(), () => startReply(session, text))}
              <div className="mx-3.5 my-1.5 h-px bg-rule" />
              {item("copy", m.copy(), () => void navigator.clipboard?.writeText(text))}
              {item("text-cursor", m.message_select(), () => setSelecting(true), true)}
              {!mine && canSpeak() && item("speaker", speaking ? m.message_read_stop() : m.message_read(), () => toggleSpeech(event, text))}
              {run && item("hash", m.message_copy_run(), () => void navigator.clipboard?.writeText(run))}
            </div>
          )}
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  );
}

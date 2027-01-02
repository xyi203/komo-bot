import { reactToMessage, uuid } from "@komo/api";
import { createContext, useContext, useEffect, useState } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { useSessionId } from "./context";
import { quoteLine, startReply } from "./quote";
import { applyReaction, EMOJIS, type Reactions } from "./reactions";
import { canSpeak, toggleSpeech, useSpeaking } from "./speech";

/** 对话里的一条消息：工具按它的事件 ID 认。 */
export interface Message {
  event: string;
  text: string;
  /** 用户说的；不给就是 bot 说的。 */
  mine?: boolean;
  /** 出自哪次运行；投进来的话没有。 */
  run?: string;
}

const ReactionsContext = createContext<Reactions>(new Map());
export const ReactionsProvider = ReactionsContext.Provider;

/** 一条消息上点着的表情。点了先画上，事件流里出现再以它为准；没点上就退回去并说一声。 */
export function useReactions({ event, text, mine = false }: Message) {
  const session = useSessionId();
  const said = useContext(ReactionsContext).get(event);
  const [waiting, setWaiting] = useState<Record<string, boolean>>({});
  const settle = (emoji: string) => setWaiting((all) => Object.fromEntries(Object.entries(all).filter(([one]) => one !== emoji)));
  useEffect(() => {
    setWaiting((all) => {
      const left = Object.entries(all).filter(([emoji, on]) => (said?.includes(emoji) ?? false) !== on);
      return left.length === Object.keys(all).length ? all : Object.fromEntries(left);
    });
  }, [said]);
  const shown: Reactions = new Map([[event, said ?? []]]);
  for (const [emoji, on] of Object.entries(waiting)) if ((said?.includes(emoji) ?? false) !== on) applyReaction(shown, { on, emoji, event });
  const emojis = shown.get(event) ?? [];
  const toggle = (emoji: string) => {
    if (!session) return;
    const on = !emojis.includes(emoji);
    setWaiting((all) => ({ ...all, [emoji]: on }));
    reactToMessage(session, { request_key: uuid(), event, emoji, on, mine, quote: quoteLine(text) }).catch((error: unknown) => {
      settle(emoji);
      showToast(m.message_react_error({ message: errorText(error) }));
    });
  };
  return { emojis, toggle };
}

export type ReactionState = ReturnType<typeof useReactions>;

/**
 * 气泡旁边的工具，照 Grok Bot 的电脑端：点表情、回复、「⋯」（复制、复制运行编号、朗读）。放在气泡里面、画在它外侧的下角（bot 的在右，
 * 用户的在左、顺序反过来），不占正文的位置。悬停或键盘聚焦气泡时才出现，菜单开着时留着。窄屏没有。
 */
export function MessageTools({ message, reactions }: { message: Message; reactions: ReactionState }) {
  const { event, text, mine, run } = message;
  const session = useSessionId();
  const speaking = useSpeaking(event);
  return (
    <div
      className={cn(
        "absolute bottom-1.5 flex items-center gap-0.5 opacity-0 transition-opacity narrow:hidden",
        "group-hover/bubble:opacity-100 has-[:focus-visible]:opacity-100 has-[[data-state=open]]:opacity-100",
        mine ? "right-full flex-row-reverse pr-2" : "left-full pl-2",
      )}
    >
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton name="smile" size="compact" label={m.message_react()} />
        </DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="center" className="flex w-auto gap-0.5 rounded-full p-1">
          {EMOJIS.map((emoji) => {
            const on = reactions.emojis.includes(emoji);
            return (
              <DropdownMenuItem
                key={emoji}
                aria-label={on ? m.message_unreact({ emoji }) : m.message_react_with({ emoji })}
                onSelect={() => reactions.toggle(emoji)}
                className={cn("size-8.5 justify-center rounded-full px-0 text-[18px]", on && "bg-active")}
              >
                {emoji}
              </DropdownMenuItem>
            );
          })}
        </DropdownMenuContent>
      </DropdownMenu>
      {session && <IconButton name="reply" size="compact" label={m.message_reply()} onClick={() => startReply(session, text)} className={cn(mine && "-scale-x-100")} />}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" size="compact" label={m.message_more()} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-auto min-w-42">
          <DropdownMenuItem onSelect={() => void navigator.clipboard?.writeText(text)}>
            <Icon name="copy" className="text-muted" />
            {m.copy()}
          </DropdownMenuItem>
          {run && (
            <DropdownMenuItem onSelect={() => void navigator.clipboard?.writeText(run)}>
              <Icon name="hash" className="text-muted" />
              {m.message_copy_run()}
            </DropdownMenuItem>
          )}
          {!mine && canSpeak() && (
            <DropdownMenuItem onSelect={() => toggleSpeech(event, text)}>
              <Icon name="speaker" className="text-muted" />
              {speaking ? m.message_read_stop() : m.message_read()}
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

/** 气泡下面点着的表情，再点一下收回。 */
export function ReactionPills({ reactions, className }: { reactions: ReactionState; className?: string }) {
  if (!reactions.emojis.length) return null;
  return (
    <div className={cn("mt-1 flex gap-1", className)}>
      {reactions.emojis.map((emoji) => (
        <button
          key={emoji}
          type="button"
          aria-label={m.message_unreact({ emoji })}
          title={m.message_unreact({ emoji })}
          onClick={() => reactions.toggle(emoji)}
          className="grid h-6.5 min-w-8.5 cursor-pointer place-items-center rounded-full bg-raised px-2 text-body leading-none shadow-ring hover:bg-active"
        >
          {emoji}
        </button>
      ))}
    </div>
  );
}

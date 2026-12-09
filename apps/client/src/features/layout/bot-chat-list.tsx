import { archiveChat, createChat, invalidateChats, renameChat, restoreChat, useBotChats } from "@komo/api";
import type { BotRow, ChatRow } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type KeyboardEvent } from "react";
import { Icon } from "@/components/icon";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { errorText } from "@/lib/errors";
import { formatChatTime } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/*
 * 侧栏里一个 bot 的支线对话（docs/redesign-product.md §4.1，D2 允许随手新建）：主对话之下、worker 之上，
 * 最底下是折起来的「已归档」。行上右键或「⋯」出菜单：改名（就地改）、归档（逻辑删除）；归档的行菜单里是恢复。
 * 标题在第一轮之后由 Gateway 按内容自动起（会话的临时标题换成模型起的）。
 */

const row =
  "flex min-w-0 cursor-pointer items-center gap-2 rounded-inner px-2.5 py-1.5 text-label leading-5 text-muted no-underline transition-colors hover:bg-hover hover:text-text";

/** 这一行归不归这个 bot：老 Gateway 的行上没有 `bot`，那时只算给默认 bot。 */
const ownedBy = (chat: ChatRow, bot: BotRow) => (chat.bot ? chat.bot === bot.id : bot.default);

/** 这个 bot 的支线对话（不含主对话），次序同 Gateway（在等你的在前，再按最后一句话倒序）。 */
export function useSideChats(bot: BotRow, archived = false) {
  const chats = useBotChats(bot.id, archived);
  return (chats.data?.chats ?? []).filter((chat) => !chat.main && ownedBy(chat, bot));
}

/** 新建对话：这个 bot 已经有一段还没说过话的空对话就直接进它，不再多建一段。 */
export function useNewChat(bot: BotRow, sides: readonly ChatRow[]) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const start = async () => {
    const blank = sides.find((chat) => !chat.lastMessage && !chat.running && !chat.waiting);
    if (blank) return void navigate({ to: "/sessions/$sessionId", params: { sessionId: blank.id } });
    if (busy) return;
    setBusy(true);
    try {
      const created = await createChat(bot.id);
      await invalidateChats(queryClient);
      void navigate({ to: "/sessions/$sessionId", params: { sessionId: created.session } });
    } catch (error) {
      showToast(m.chat_new_error({ message: errorText(error) }));
    } finally {
      setBusy(false);
    }
  };
  return { start, busy };
}

/** 「新对话」那一行。 */
export function NewChatRow({ bot, sides }: { bot: BotRow; sides: readonly ChatRow[] }) {
  const { start, busy } = useNewChat(bot, sides);
  return (
    <button type="button" disabled={busy} onClick={() => void start()} title={m.chat_new_for({ name: bot.name })} className={cn(row, "w-full text-left disabled:cursor-default")}>
      <span className="grid size-3 shrink-0 place-items-center">
        <Icon name="plus" className="size-3" />
      </span>
      <span className="min-w-0 flex-1 truncate">{m.chat_new()}</span>
    </button>
  );
}

/** 支线对话的几行。 */
export function SideChatRows({ bot, sides, pathname }: { bot: BotRow; sides: readonly ChatRow[]; pathname: string }) {
  return (
    <>
      {sides.map((chat) => (
        <SideChatRow key={chat.id} bot={bot} chat={chat} current={pathname === `/sessions/${chat.id}`} />
      ))}
    </>
  );
}

/** 最底下折起来的「已归档（n）」：没有归档的就不画。 */
export function ArchivedChats({ bot, pathname }: { bot: BotRow; pathname: string }) {
  const archived = useSideChats(bot, true);
  const [open, setOpen] = useState(false);
  if (!archived.length) return null;
  return (
    <>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn(row, "w-full text-left text-faint")}>
        <span className="grid size-3 shrink-0 place-items-center">
          <Icon name="right" className={cn("size-3 transition-transform", open && "rotate-90")} />
        </span>
        <span className="min-w-0 flex-1 truncate">{m.chat_archived_list({ count: archived.length })}</span>
      </button>
      {open && archived.map((chat) => <SideChatRow key={chat.id} bot={bot} chat={chat} archived current={pathname === `/sessions/${chat.id}`} />)}
    </>
  );
}

function SideChatRow({ bot, chat, current, archived = false }: { bot: BotRow; chat: ChatRow; current: boolean; archived?: boolean }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [menu, setMenu] = useState(false);
  const [editing, setEditing] = useState(false);
  const title = chat.title || m.chat_new();

  const archive = async () => {
    try {
      await archiveChat(chat.id);
      await invalidateChats(queryClient);
      showToast(m.chat_archived({ title }));
      if (current) void navigate({ to: "/bots/$id", params: { id: bot.id } });
    } catch (error) {
      showToast(m.chat_archive_error({ message: errorText(error) }));
    }
  };
  const restore = async () => {
    try {
      await restoreChat(chat.id);
      await invalidateChats(queryClient);
    } catch (error) {
      showToast(m.chat_restore_error({ message: errorText(error) }));
    }
  };

  if (editing) return <RenameField chat={chat} title={title} onDone={() => setEditing(false)} />;
  return (
    <div
      className="group/chat relative"
      onContextMenu={(event) => {
        event.preventDefault();
        setMenu(true);
      }}
    >
      <Link to="/sessions/$sessionId" params={{ sessionId: chat.id }} aria-current={current ? "page" : undefined} className={cn(row, "pr-8", archived && "text-faint", current && "bg-active text-text")}>
        <span className="grid size-3 shrink-0 place-items-center">
          {chat.waiting ? (
            <span role="img" aria-label={m.goal_task_waiting()} className="size-2 rounded-full border-2 border-wait-dot" />
          ) : chat.running ? (
            <span role="img" aria-label={m.goal_task_running()} className="size-2 animate-breathe rounded-full bg-accent" />
          ) : (
            <span aria-hidden="true" className="size-1 rounded-full bg-control" />
          )}
        </span>
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {chat.lastMessage && (
          <span className="shrink-0 text-small text-faint tabular-nums group-focus-within/chat:invisible group-hover/chat:invisible">{formatChatTime(chat.lastMessageAt)}</span>
        )}
      </Link>
      <DropdownMenu open={menu} onOpenChange={setMenu}>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            aria-label={m.chat_menu({ title })}
            title={m.chat_menu({ title })}
            className="absolute top-1/2 right-1 grid size-6 -translate-y-1/2 cursor-pointer place-items-center rounded-full text-faint opacity-0 transition-opacity group-hover/chat:opacity-100 hover:bg-active hover:text-text focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100"
          >
            <Icon name="more" className="size-3.5" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          <DropdownMenuItem size="compact" onSelect={() => setEditing(true)}>
            {m.chat_rename()}
          </DropdownMenuItem>
          {archived ? (
            <DropdownMenuItem size="compact" onSelect={() => void restore()}>
              {m.chat_restore()}
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem size="compact" onSelect={() => void archive()}>
              {m.chat_archive()}
            </DropdownMenuItem>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

/** 就地改名：回车或失焦存，Esc 放弃；没改或删空就不存。 */
function RenameField({ chat, title, onDone }: { chat: ChatRow; title: string; onDone: () => void }) {
  const queryClient = useQueryClient();
  const [value, setValue] = useState(chat.title);
  const [saving, setSaving] = useState(false);
  const save = async () => {
    const name = value.trim();
    if (saving) return;
    if (!name || name === chat.title) return onDone();
    setSaving(true);
    try {
      await renameChat(chat.id, name);
      await invalidateChats(queryClient);
    } catch (error) {
      showToast(m.chat_rename_error({ message: errorText(error) }));
    }
    onDone();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter" && !event.nativeEvent.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      void save();
    } else if (event.key === "Escape") {
      event.preventDefault();
      onDone();
    }
  };
  return (
    <input
      autoFocus
      aria-label={m.chat_rename_label()}
      value={value}
      placeholder={title}
      maxLength={80}
      disabled={saving}
      onChange={(event) => setValue(event.target.value)}
      onKeyDown={onKeyDown}
      onBlur={() => void save()}
      onFocus={(event) => event.target.select()}
      className="h-8 w-full min-w-0 rounded-inner bg-surface px-2.5 text-label text-text shadow-[0_0_0_1px_var(--color-border)] outline-none"
    />
  );
}

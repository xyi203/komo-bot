import { chatKeys, createChat, fetchBotChats, invalidateChats, renameChat, useArchivedWorkers, useBotActivity, useBotChats } from "@komo/api";
import type { BotRow, ChatRow, TaskSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type KeyboardEvent, type ReactNode } from "react";
import { expandId, useExpanded } from "./expand-memory";
import { Icon } from "@/components/icon";
import { IconButton } from "@/components/ui/icon-button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { errorText } from "@/lib/errors";
import { useSessionActions } from "@/features/sessions/session-actions";
import { ChatMark, workerToneLabel, workerToneText } from "@/features/sessions/worker";
import { formatChatTime } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/*
 * 侧栏里一个 bot 的支线对话（docs/redesign-product.md §4.1，D2 允许随手新建，入口是 bot 行右侧的「+」）：主对话之下，各自派出的
 * worker 跟在后面（同一缩进），最底下是折起来的「已归档」（对话与 worker 共用一组）。行上右键或「⋯」出菜单：改名（就地改）、归档、删除（二次确认）；
 * 归档的行菜单里是取消归档。归档 / 删除的规则见 session-actions.tsx。
 * 标题在第一轮之后由 Gateway 按内容自动起（会话的临时标题换成模型起的）。
 */

export const chatRow =
  "flex min-h-[34px] min-w-0 cursor-pointer items-center gap-2 rounded-control px-2.5 py-1.5 text-label leading-5 text-muted no-underline transition-colors hover:bg-hover hover:text-text narrow:min-h-10";

/**
 * 行尾「⋯」的位置：平时不占，标题用满整行；悬停、键盘聚焦、菜单开着、触屏（一直显示）时才让出来。
 * 类名要整串写出来，Tailwind 才扫得到。
 */
export const menuRoom = (group: "chat" | "worker", open: boolean) =>
  cn(
    "[@media(hover:none)]:pr-8",
    group === "chat" ? "group-hover/chat:pr-8 group-has-focus-visible/chat:pr-8" : "group-hover/worker:pr-8 group-has-focus-visible/worker:pr-8",
    open && "pr-8",
  );

/** 这一行归不归这个 bot：老 Gateway 的行上没有 `bot`，那时只算给默认 bot。 */
export const ownedBy = (chat: ChatRow, bot: BotRow) => (chat.bot ? chat.bot === bot.id : bot.default);

/** 这个 bot 的支线对话（不含主对话），次序同 Gateway（在等你的在前，再按最后一句话倒序）。 */
export function useSideChats(bot: BotRow, archived = false, enabled = true) {
  const chats = useBotChats(bot.id, archived, enabled);
  return (chats.data?.chats ?? []).filter((chat) => !chat.main && ownedBy(chat, bot));
}

/**
 * 新建对话：这个 bot 已经有一段还没说过话的空对话就直接进它，不再多建一段。`sides` 不给（侧栏里折起的 bot 不取对话列表）
 * 就在点下去时取一次再判断。
 */
export function useNewChat(bot: BotRow, sides?: readonly ChatRow[]) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const start = async () => {
    let rows = sides;
    if (!rows) {
      try {
        const data = await queryClient.fetchQuery({ queryKey: chatKeys.ofBot(bot.id, false), queryFn: () => fetchBotChats(bot.id), staleTime: 5000 });
        rows = data.chats.filter((chat) => !chat.main && ownedBy(chat, bot));
      } catch {
        rows = []; // 取不到就照常新建
      }
    }
    const blank = rows.find((chat) => !chat.lastMessage && !chat.running && !chat.waiting);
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

/** 支线对话的几行；`below` 给每段对话下面挂它派出的 worker（侧栏的树）。 */
export function SideChatRows({ bot, sides, pathname, below }: { bot: BotRow; sides: readonly ChatRow[]; pathname: string; below?: (chat: ChatRow) => ReactNode }) {
  return (
    <>
      {sides.map((chat) => (
        <div key={chat.id} className="flex flex-col gap-0.5">
          <SideChatRow bot={bot} chat={chat} current={pathname === `/sessions/${chat.id}`} />
          {below?.(chat)}
        </div>
      ))}
    </>
  );
}

/**
 * 最底下折起来的「已归档（n）」：对话与 worker 共用一组，默认折起，先对话后 worker（worker 用扳手图标）；都没有就不画。
 * `workerRow` 由侧栏给（worker 行在 sidebar.tsx 里画）。
 */
export function ArchivedChats({ bot, pathname, workerRow }: { bot: BotRow; pathname: string; workerRow?: (worker: TaskSummary) => ReactNode }) {
  // 展开 / 收起按 bot 记在 localStorage（expand-memory.ts），刷新、换路由都照旧
  const [open, setOpen] = useExpanded(expandId("archived", bot.id), null);
  // 个数由 bot 活动带（`archived`）：折着时不取两份清单，展开才取；老 Gateway 不带这个数，照旧先取清单来数
  const activity = useBotActivity(bot.id);
  const known = activity.data?.archived;
  // 活动还没回来时先不取（不然首屏照旧两份清单）；回来了没有这个数（老 Gateway）或出错才退回取清单
  const legacy = (activity.isSuccess && known === undefined) || activity.isError;
  const lists = open || legacy;
  const archived = useSideChats(bot, true, lists);
  const workers = useArchivedWorkers(bot.id, lists).data?.tasks ?? [];
  const shownWorkers = workerRow ? workers : [];
  const count = open || legacy ? archived.length + shownWorkers.length || (known ?? 0) : (known ?? 0);
  if (!count) return null;
  return (
    <>
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={cn(chatRow, "w-full text-left text-faint")}>
        <span className="grid size-4 shrink-0 place-items-center">
          <Icon name="right" className={cn("size-3 transition-transform", open && "rotate-90")} />
        </span>
        <span className="min-w-0 flex-1 truncate">{m.chat_archived_list({ count })}</span>
      </button>
      {open && archived.map((chat) => <SideChatRow key={chat.id} bot={bot} chat={chat} archived current={pathname === `/sessions/${chat.id}`} />)}
      {open && shownWorkers.map((worker) => workerRow?.(worker))}
    </>
  );
}

function SideChatRow({ bot, chat, current, archived = false }: { bot: BotRow; chat: ChatRow; current: boolean; archived?: boolean }) {
  const navigate = useNavigate();
  const [menu, setMenu] = useState(false);
  const [editing, setEditing] = useState(false);
  const title = chat.title || m.chat_new();
  const actions = useSessionActions({ id: chat.id, title, worker: false, archived, running: chat.running }, () => {
    if (current) void navigate({ to: "/bots/$id", params: { id: bot.id } });
  });

  if (editing) return <RenameField chat={chat} title={title} onDone={() => setEditing(false)} />;
  return (
    <div
      className="group/chat relative"
      onContextMenu={(event) => {
        event.preventDefault();
        setMenu(true);
      }}
    >
      <Link to="/sessions/$sessionId" params={{ sessionId: chat.id }} aria-current={current ? "page" : undefined} title={chat.lastMessage ? `${title}\n${formatChatTime(chat.lastMessageAt)}` : title} className={cn(chatRow, menuRoom("chat", menu), archived ? "text-faint" : "text-text", current && "bg-active text-text")}>
        <ChatMark running={chat.running} waiting={chat.waiting} className={cn(archived && "text-faint")} />
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {chat.waiting ? (
          <span className={`shrink-0 text-small ${workerToneText("waiting")}`}>{workerToneLabel("waiting")}</span>
        ) : (
          // 宽屏的侧栏窄，时间只在悬停说明里；手机上铺满一屏，放得下
          chat.lastMessage && <span className="hidden shrink-0 text-small text-faint tabular-nums narrow:inline">{formatChatTime(chat.lastMessageAt)}</span>
        )}
      </Link>
      <DropdownMenu open={menu} onOpenChange={setMenu}>
        <DropdownMenuTrigger asChild>
          <IconButton
            name="more"
            size="sm"
            label={m.chat_menu({ title })}
            className="absolute top-1/2 right-1 size-6 -translate-y-1/2 rounded-full text-faint opacity-0 transition-opacity group-hover/chat:opacity-100 group-has-focus-visible/chat:opacity-100 hover:bg-active data-[state=open]:opacity-100 narrow:absolute [@media(hover:none)]:opacity-100"
          />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact" onCloseAutoFocus={(event) => event.preventDefault()}>
          <DropdownMenuItem size="compact" onSelect={() => setEditing(true)}>
            {m.chat_rename()}
          </DropdownMenuItem>
          {actions.items}
        </DropdownMenuContent>
      </DropdownMenu>
      {actions.dialog}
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
      className="h-8 w-full min-w-0 rounded-control bg-surface px-2.5 text-label text-text shadow-[0_0_0_1px_var(--color-border)] outline-none"
    />
  );
}

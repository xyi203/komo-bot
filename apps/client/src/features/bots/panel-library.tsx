import { keys, starLibraryItem, useLibrary } from "@komo/api";
import type { BotRow, LibraryItem } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { DropdownMenu, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { formatDateTime, formatMonth, formatRelative } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { PanelPage } from "./bot-panel-page";
import { groupLibrary, pickLibrary, type LibraryTab } from "./library";
import { LibraryPreview } from "./library-preview";

const TABS: LibraryTab[] = ["all", "links", "files"];
const tabLabel = (tab: LibraryTab) => ({ all: m.library_tab_all, links: m.library_tab_links, files: m.library_tab_files })[tab]();

/** 手机上资料页往里的一页，筛选和搜索在顶栏右边。 */
export function LibraryPlace({ bot, onBack }: { bot: BotRow; onBack: () => void }) {
  return (
    <Library bot={bot}>
      {(action, list) => (
        <PanelPage title={m.library_title()} onBack={onBack} action={action}>
          {list}
        </PanelPage>
      )}
    </Library>
  );
}

/** 电脑上资料页的一个标签，筛选和搜索跟分类在同一行。 */
export function LibraryPanel({ bot }: { bot: BotRow }) {
  return <Library bot={bot} inline>{(_, list) => list}</Library>;
}

/** 这个 bot 自己交付过的文件和链接。 */
function Library({ bot, inline, children }: { bot: BotRow; inline?: boolean; children: (action: ReactNode, list: ReactNode) => ReactNode }) {
  const [tab, setTab] = useState<LibraryTab>("all");
  const [starred, setStarred] = useState(false);
  const [query, setQuery] = useState<string>();
  const [open, setOpen] = useState<LibraryItem>();
  const library = useLibrary(bot.id);
  const items = library.data?.items ?? [];
  const found = pickLibrary(items, tab, query ?? "").filter((item) => !starred || item.starred);
  const capsule = "size-10 text-text hover:bg-transparent narrow:size-11 narrow:after:inset-0";
  const action = items.length > 0 && (
    <span className="flex rounded-full bg-float px-0.5 shadow-ring-control">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton label={m.library_filter()} className={capsule}>
            <span className="relative">
              <Icon name="filter" className="size-4.5" />
              {starred && <span className="absolute -top-0.5 -right-1 size-1.5 rounded-full bg-text" />}
            </span>
          </IconButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-44">
          <DropdownMenuRadioGroup value={starred ? "starred" : "all"} onValueChange={(value) => setStarred(value === "starred")}>
            <DropdownMenuRadioItem value="all" className="narrow:h-11">
              {m.library_filter_all()}
            </DropdownMenuRadioItem>
            <DropdownMenuRadioItem value="starred" className="narrow:h-11">
              {m.library_filter_starred()}
            </DropdownMenuRadioItem>
          </DropdownMenuRadioGroup>
        </DropdownMenuContent>
      </DropdownMenu>
      <IconButton label={m.library_search()} aria-expanded={query !== undefined} onClick={() => setQuery(query === undefined ? "" : undefined)} className={capsule}>
        <Icon name={query === undefined ? "search" : "x"} className="size-4.5" />
      </IconButton>
    </span>
  );
  return children(
    action,
    <>
      <div data-ground={inline ? undefined : ""} className="flex flex-col">
        {items.length > 0 && query !== undefined && (
          <input
            type="search"
            autoFocus
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={m.library_search()}
            aria-label={m.library_search()}
            className="mb-3 h-9 w-full rounded-full border-0 bg-float px-4 text-body text-text shadow-ring-control outline-none placeholder:text-faint [&::-webkit-search-cancel-button]:hidden narrow:h-11 narrow:text-[16px]"
          />
        )}
        {items.length > 0 && (
          <div role="group" aria-label={m.library_title()} className="flex items-center gap-2">
            {TABS.map((value) => (
              <button
                key={value}
                type="button"
                aria-pressed={tab === value}
                onClick={() => setTab(value)}
                className="relative h-8.5 cursor-pointer rounded-full bg-active px-3.5 text-body text-text transition-colors after:absolute after:-inset-y-1.5 after:inset-x-0 aria-pressed:bg-primary aria-pressed:text-on-primary"
              >
                {tabLabel(value)}
              </button>
            ))}
            {inline && <span className="ml-auto">{action}</span>}
          </div>
        )}
        {library.isError ? (
          <BlockError message={m.library_error({ message: errorText(library.error) })} onRetry={() => void library.refetch()} />
        ) : !library.data ? (
          <SkeletonRows count={3} />
        ) : found.length ? (
          groupLibrary(found).map((group) => (
            <section key={group.key} className="mt-5">
              <h3 className="m-0 mb-2 px-4.5 text-label font-normal text-faint">{groupLabel(group.key)}</h3>
              <ul className="m-0 list-none overflow-hidden rounded-card bg-hover p-0">
                {group.items.map((item) => (
                  <Row key={item.id} item={item} onOpen={() => setOpen(item)} />
                ))}
              </ul>
            </section>
          ))
        ) : (
          <p className={cn("m-0 rounded-[14px] bg-hover px-4.5 py-4 text-label text-muted", items.length && "mt-5")}>{items.length ? m.library_none_found() : m.library_empty()}</p>
        )}
      </div>
      {open && <LibraryPreview item={open} onClose={() => setOpen(undefined)} />}
    </>,
  );
}

function groupLabel(key: string): string {
  if (key === "starred") return m.library_group_starred();
  if (key === "week") return m.library_group_week();
  if (key === "month") return m.library_group_month();
  return formatMonth(`${key}-01T00:00:00`);
}

const main = "flex min-w-0 flex-1 cursor-pointer items-center gap-3 self-stretch text-left text-text no-underline";

function Row({ item, onOpen }: { item: LibraryItem; onOpen: () => void }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const star = async () => {
    setBusy(true);
    try {
      await starLibraryItem(item.id, !item.starred);
      await queryClient.invalidateQueries({ queryKey: keys.library });
    } catch (error) {
      showToast(errorText(error));
    }
    setBusy(false);
  };
  const about = item.url
    ? new URL(item.url).hostname
    : [m.library_file(), formatRelative(item.updated_at), item.version > 1 && m.library_version({ version: item.version })].filter(Boolean).join(" · ");
  const body = (
    <>
      <span className="grid size-7 shrink-0 place-items-center rounded-control bg-float text-muted shadow-ring">
        <Icon name={item.url ? "globe" : "file"} className="size-4" />
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5 narrow:text-[17px] narrow:leading-6" title={item.url ?? item.file?.name}>
          {item.title}
        </span>
        <span className="block truncate text-label text-muted tabular-nums" title={formatDateTime(item.updated_at)}>
          {about}
        </span>
      </span>
    </>
  );
  return (
    <li className="relative flex min-h-16 items-center pr-3 pl-4.5 not-last:after:absolute not-last:after:right-0 not-last:after:bottom-0 not-last:after:left-14.5 not-last:after:h-px not-last:after:bg-control narrow:min-h-18">
      {item.url ? (
        <a href={item.url} target="_blank" rel="noreferrer" className={main}>
          {body}
        </a>
      ) : (
        <button type="button" onClick={onOpen} className={main}>
          {body}
        </button>
      )}
      <IconButton label={item.starred ? m.library_unstar() : m.library_star()} aria-pressed={item.starred} disabled={busy} onClick={() => void star()} className="hover:bg-transparent">
        <Icon name="star" solid={item.starred} className={item.starred ? "text-text" : undefined} />
      </IconButton>
    </li>
  );
}

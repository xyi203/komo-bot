import { keys, starLibraryItem, useBots, useLibrary } from "@komo/api";
import type { BotRow, LibraryItem } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { IconButton } from "@/components/ui/icon-button";
import { Group, Segmented, TextInput } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { formatDateTime, formatStamp } from "@/lib/format";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { PanelPage } from "./bot-panel-page";
import { pickLibrary, type LibraryTab } from "./library";
import { LibraryPreview } from "./library-preview";

/** 这个 bot 交付过的文件和链接；底部可以换成看所有 bot 的，已经删除的 bot 留下的也在那里。 */
export function LibraryPlace({ bot, onBack }: { bot: BotRow; onBack: () => void }) {
  const [everyone, setEveryone] = useState(false);
  const [tab, setTab] = useState<LibraryTab>("all");
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState<LibraryItem>();
  const library = useLibrary(everyone ? undefined : bot.id);
  // 名字按网页的显示规则来（默认 bot 没起过名字的显示成 Komo Bot）
  const bots = useBots().data?.bots;
  const items = library.data?.items ?? [];
  const found = pickLibrary(items, tab, query);
  return (
    <PanelPage title={everyone ? m.library_everyone() : m.library_title()} onBack={onBack}>
      <div className="flex flex-col gap-3">
        <Segmented
          label={m.library_title()}
          value={tab}
          onChange={setTab}
          options={[
            { value: "all", label: m.library_tab_all() },
            { value: "links", label: m.library_tab_links() },
            { value: "files", label: m.library_tab_files() },
          ]}
        />
        <TextInput type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={m.library_search()} aria-label={m.library_search()} className="w-full" />
        {library.isError ? (
          <BlockError message={m.library_error({ message: errorText(library.error) })} onRetry={() => void library.refetch()} />
        ) : !library.data ? (
          <SkeletonRows count={3} />
        ) : (
          <div>
            <Group>
              {found.map((item) => (
                <Row key={item.id} item={item} owner={everyone ? (bots?.find((row) => row.id === item.bot)?.name ?? item.bot_name ?? m.library_deleted_bot()) : undefined} onOpen={() => setOpen(item)} />
              ))}
              {!found.length && <p className="m-0 py-4 text-label text-muted">{items.length ? m.library_none_found() : m.library_empty()}</p>}
            </Group>
          </div>
        )}
        <button type="button" onClick={() => setEveryone(!everyone)} className="min-h-11 cursor-pointer self-center text-label font-medium text-muted hover:text-text">
          {everyone ? m.library_only({ name: bot.name }) : m.library_show_everyone()}
        </button>
      </div>
      {open && <LibraryPreview item={open} onClose={() => setOpen(undefined)} />}
    </PanelPage>
  );
}

const main = "flex min-w-0 flex-1 cursor-pointer items-center gap-3 py-2.5 text-left text-text no-underline";

function Row({ item, owner, onOpen }: { item: LibraryItem; owner?: string; onOpen: () => void }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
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
  const about = [owner, formatStamp(item.updated_at), item.version > 1 && m.library_version({ version: item.version })].filter(Boolean).join(" · ");
  const body = (
    <>
      <Icon name={item.url ? "globe" : "file"} className="size-4.5 text-muted" />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5" title={item.url ?? item.file?.name}>
          {item.title}
        </span>
        <span className="block truncate text-small text-muted tabular-nums" title={formatDateTime(item.updated_at)}>
          {about}
        </span>
      </span>
    </>
  );
  return (
    <div className="flex min-h-14 items-center gap-1 border-b border-rule last:border-b-0 narrow:gap-3">
      {item.url ? (
        <a href={item.url} target="_blank" rel="noreferrer" className={main}>
          {body}
        </a>
      ) : (
        <button type="button" onClick={onOpen} className={main}>
          {body}
        </button>
      )}
      <IconButton name="chat" label={m.library_to_chat()} onClick={() => void navigate({ to: "/sessions/$sessionId", params: { sessionId: item.session } })} />
      <IconButton label={item.starred ? m.library_unstar() : m.library_star()} aria-pressed={item.starred} disabled={busy} onClick={() => void star()}>
        <Icon name="star" solid={item.starred} className={item.starred ? "text-text" : undefined} />
      </IconButton>
    </div>
  );
}

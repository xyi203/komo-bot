import { useBot, useBotRecall, useMemoryStatus } from "@komo/api";
import type { MemoryRecallHit } from "@komo/protocol";
import { useEffect, useState } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, SkeletonRows } from "@/components/page";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { openSettings } from "@/features/settings/store";
import { Hint, listClass, rowClass, Section } from "@/features/items/parts";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { kindName, scopeName } from "./memory";
import { MemoryDoc, OnDemandSection, SharedSummary, WholeDocEditor } from "./memory-docs";

function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(id);
  }, [value, ms]);
  return settled;
}

const docTab =
  "h-8 rounded-full px-3.5 text-label text-muted transition-colors hover:text-text data-[state=active]:bg-thumb data-[state=active]:text-text data-[state=active]:shadow-[0_0_0_1px_var(--color-border)]";

/**
 * bot 设置页的「记忆」标签：**记忆归 bot**（docs/memory-redesign.md §9）。`SOUL.md` 与 `MEMORY.md` 用标签页切换（MEMORY.md 上面是每次都带的
 * 共享记忆，折叠，去设置改；逐行改，删与换的原行进 `memory/archive.md`）；再是用到时查的主题与 archive；每份都能看历史、恢复；最后按这个 bot 搜 Hindsight。
 */
export function BotMemoryTab({ id }: { id: string }) {
  const bot = useBot(id);
  if (bot.isError) return <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />;
  if (!bot.data) return <SkeletonRows count={4} />;
  return (
    <>
      <Section title={m.bots_docs_title()}>
        <Tabs defaultValue="soul" className="mt-2">
          <TabsList aria-label={m.bots_docs_title()} className="gap-0.5 rounded-full bg-raised p-1">
            <TabsTrigger value="soul" className={docTab}>
              SOUL.md
            </TabsTrigger>
            <TabsTrigger value="memory" className={docTab}>
              MEMORY.md
            </TabsTrigger>
          </TabsList>
          <TabsContent value="soul" className="mt-4">
            <Hint className="mt-0 mb-2">{m.bots_soul_hint()}</Hint>
            <WholeDocEditor owner={{ bot: id }} path="SOUL.md" label="SOUL.md" placeholder={m.bots_soul_placeholder()} />
          </TabsContent>
          {/* MemoryDoc 自带一节（节标题「每次都带」）：放进标签页后收掉它的上边距 */}
          <TabsContent value="memory" className="mt-4 [&>section]:mt-5">
            <SharedSummary onEdit={() => openSettings("memory")} />
            <MemoryDoc owner={{ bot: id }} title={m.mem_always()} hint={m.bots_memory_hint()} />
          </TabsContent>
        </Tabs>
      </Section>
      <OnDemandSection owner={{ bot: id }} />
      <RecallSection id={id} memory={bot.data.memory} />
    </>
  );
}

// ---- 搜这个 bot 的 Hindsight ----

function RecallSection({ id, memory }: { id: string; memory: string }) {
  const [query, setQuery] = useState("");
  const debounced = useDebounced(query.trim(), 250);
  const off = memory === "off";
  const recall = useBotRecall(id, off ? "" : debounced);
  const status = useMemoryStatus().data;
  const consoleUrl = status?.console_url ?? undefined;
  return (
    <Section title={m.bots_recall_title()}>
      <Hint className="mt-0 mb-2">{off ? m.bots_recall_off() : m.bots_recall_hint({ mode: memory === "private" ? m.bots_memory_mode_private() : m.bots_memory_mode_shared() })}</Hint>
      {status && !status.provider && <EmptyFrame>{m.memory_service_none()}</EmptyFrame>}
      <label className="flex h-9 min-w-0 items-center gap-2 rounded-control bg-surface px-2.5 text-faint shadow-ring-control focus-within:shadow-[0_0_0_2px_var(--color-focus)]">
        <Icon name="search" className="size-4" />
        <span className="sr-only">{m.memory_search_label()}</span>
        <input
          type="search"
          value={query}
          disabled={off}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={m.memory_search_label()}
          autoComplete="off"
          className="min-w-0 flex-1 border-0 bg-transparent text-body text-text outline-0 placeholder:text-faint"
        />
      </label>
      {debounced !== "" && !off && (
        <div className="mt-3">
          {recall.isFetching && !recall.data ? (
            <SkeletonRows count={3} className="h-9" />
          ) : recall.isError ? (
            <BlockError message={errorText(recall.error)} onRetry={() => void recall.refetch()} />
          ) : recall.data?.hits.length ? (
            <ul className={cn(listClass, "m-0 list-none p-0")}>
              {recall.data.hits.map((hit) => (
                <Hit key={hit.id} hit={hit} consoleUrl={consoleUrl} />
              ))}
            </ul>
          ) : (
            <EmptyFrame>{m.memory_none_search()}</EmptyFrame>
          )}
        </div>
      )}
    </Section>
  );
}

/** 一条召回结果：正文与一行灰字（分类、发生时间、非个人的作用域、分数），右边"在 Hindsight 中打开"。只读，删除与编辑去 Hindsight。 */
function Hit({ hit, consoleUrl }: { hit: MemoryRecallHit; consoleUrl?: string }) {
  const scope = scopeName(hit.scope);
  const sub = [
    hit.kind ? kindName(hit.kind) : null,
    hit.at ? formatRelative(hit.at) : null,
    scope === m.memory_scope_personal() ? null : scope,
    hit.score === undefined || hit.score === null ? null : m.memory_score({ score: hit.score.toFixed(2) }),
  ].filter((part): part is string => !!part);
  return (
    <li className={cn(rowClass, "grid list-none grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3")}>
      <div className="flex min-w-0 flex-col gap-0.5">
        <span className="leading-6 [overflow-wrap:anywhere]">{hit.text}</span>
        {sub.length > 0 && <span className="text-small leading-4.5 text-muted">{sub.join(" · ")}</span>}
      </div>
      {consoleUrl && (
        <a href={consoleUrl} target="_blank" rel="noreferrer" className="mt-0.5 text-label whitespace-nowrap text-muted hover:text-text">
          {m.memory_open_hindsight()}
        </a>
      )}
    </li>
  );
}

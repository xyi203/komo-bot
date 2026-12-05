import { useMemoryRecall, useProviderMemories } from "@komo/api";
import type { MemoryRecallHit, ProviderMemory } from "@komo/protocol";
import { useEffect, useState } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { listClass, rowClass } from "@/features/goals/parts";
import { errorText } from "@/lib/errors";
import { formatNumber, formatRelative } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { kindName, scopeName } from "./model";

function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(id);
  }, [value, ms]);
  return settled;
}

/**
 * 记忆页（docs/lean.md §9.3）：Hindsight 的薄页面，只读。搜索框走 `komo memory recall` 用的同一个接口（操作者身份，
 * 查全部作用域），不搜时按页列出它存着的条目；每条带分类、发生时刻与一个"在 Hindsight 中打开"的外链——删除与编辑
 * 都去它自己的控制台，komo 不重做。没配记忆服务时只说一句怎么配；连不上只在这一页里说，不影响别处。
 */
export function MemoryPage() {
  const [query, setQuery] = useState("");
  const debounced = useDebounced(query.trim(), 250);
  const searching = debounced !== "";
  const recall = useMemoryRecall(debounced);
  const list = useProviderMemories("");
  const first = list.data?.pages[0];
  const items = list.data?.pages.flatMap((page) => page.items) ?? [];
  const consoleUrl = first?.console_url ?? undefined;
  const name = first?.provider ? first.provider.charAt(0).toUpperCase() + first.provider.slice(1) : "Hindsight";

  const finding = list.isError
    ? m.memory_finding_error()
    : !first
      ? undefined
      : !first.provider
        ? m.memory_service_none()
        : first.error
          ? m.memory_provider_error({ provider: name, message: first.error })
          : m.memory_finding_total({ provider: name, total: formatNumber(first.total) });

  return (
    <Page title={m.nav_memory()} finding={finding}>
      <label className="flex h-8 min-w-0 items-center gap-2 rounded-control bg-surface px-2.5 text-faint shadow-ring-control focus-within:shadow-[0_0_0_2px_var(--color-focus)]">
        <Icon name="search" className="size-4" />
        <span className="sr-only">{m.memory_search_label()}</span>
        <input
          type="search"
          value={query}
          onChange={(ev) => setQuery(ev.target.value)}
          placeholder={m.memory_search_label()}
          autoComplete="off"
          className="min-w-0 flex-1 border-0 bg-transparent text-body text-text outline-0 placeholder:text-faint"
        />
      </label>

      {searching ? (
        <section>
          <h2 className="mt-8 mb-1 text-read font-semibold">{m.memory_list_search({ query: debounced })}</h2>
          {recall.isFetching && !recall.data ? (
            <SkeletonRows count={3} />
          ) : recall.isError ? (
            <BlockError message={errorText(recall.error)} onRetry={() => void recall.refetch()} />
          ) : recall.data?.hits.length ? (
            <ul className={listClass}>
              {recall.data.hits.map((hit) => (
                <Row key={hit.id} item={hit} score={hit.score ?? undefined} consoleUrl={consoleUrl} />
              ))}
            </ul>
          ) : (
            <EmptyFrame>{m.memory_none_search()}</EmptyFrame>
          )}
        </section>
      ) : list.isError ? (
        <BlockError message={m.memory_load_error({ message: errorText(list.error) })} onRetry={() => void list.refetch()} />
      ) : !first ? (
        <div className="mt-6">
          <SkeletonRows />
        </div>
      ) : !first.provider ? (
        <EmptyFrame className="mt-6">{m.memory_service_none()}</EmptyFrame>
      ) : first.error ? (
        <BlockError message={m.memory_provider_error({ provider: name, message: first.error })} onRetry={() => void list.refetch()} />
      ) : items.length ? (
        <ul className={cn(listClass, "mt-6")}>
          {items.map((item) => (
            <Row key={item.id} item={item} consoleUrl={consoleUrl} />
          ))}
          {list.hasNextPage && (
            <li className="py-2">
              <button
                type="button"
                disabled={list.isFetchingNextPage}
                onClick={() => void list.fetchNextPage()}
                className="cursor-pointer text-label text-muted hover:text-text disabled:cursor-progress"
              >
                {m.memory_show_rest({ count: first.total - items.length })}
              </button>
            </li>
          )}
        </ul>
      ) : (
        <EmptyFrame className="mt-6">{m.memory_provider_none()}</EmptyFrame>
      )}
    </Page>
  );
}

/** 一条：正文与一行灰字（分类、发生时间、非个人的作用域、召回分数），右边一个"在 Hindsight 中打开"。不能点开、不能改。 */
function Row({ item, score, consoleUrl }: { item: ProviderMemory | MemoryRecallHit; score?: number; consoleUrl?: string }) {
  const sub = [
    item.kind ? kindName(item.kind) : null,
    item.at ? formatRelative(item.at) : null,
    scopeName(item.scope) === m.memory_scope_personal() ? null : scopeName(item.scope),
    score === undefined ? null : m.memory_score({ score: score.toFixed(2) }),
  ].filter((x): x is string => !!x);
  return (
    <li className={cn(rowClass, "grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3")}>
      <div className="flex min-w-0 flex-col gap-0.5">
        <span className="leading-6 [overflow-wrap:anywhere]">{item.text}</span>
        {sub.length > 0 && (
          <span className="text-small leading-4.5 text-muted">
            {sub.map((part, i) => (
              <span key={i}>
                {i > 0 && <span className="mx-1.5 text-faint">·</span>}
                {part}
              </span>
            ))}
          </span>
        )}
      </div>
      {consoleUrl && (
        <a href={consoleUrl} target="_blank" rel="noreferrer" className="mt-0.5 text-label whitespace-nowrap text-muted hover:text-text">
          {m.memory_open_hindsight()}
        </a>
      )}
    </li>
  );
}

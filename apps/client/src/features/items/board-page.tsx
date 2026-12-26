import { useActivity, useMatterList } from "@komo/api";
import type { ActivityItemRow, Item, ItemAsk } from "@komo/protocol";
import { Link, Outlet, useNavigate, useParams } from "@tanstack/react-router";
import { useEffect, useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { When } from "@/features/activity/when";
import { errorText } from "@/lib/errors";
import { useNarrow } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BOARD_COLUMNS, boardOf } from "./columns";
import { GoalNewDialog } from "./goal-new";
import { useBotIndex } from "./goal-timeline";
import { firstLine, statusLabel } from "./model";

/**
 * 事项看板（docs/web.md §12）：没结案的按状态分列，不能拖（状态由 bot 和你在详情里改）；结了的收在「已完成」按钮里。
 * 点一张卡，宽屏在右边开详情（`/goals/$id`，看板不动），窄屏详情占整屏。
 */
export function BoardPage() {
  const selected = useParams({ strict: false }).id;
  const narrow = useNarrow();
  const navigate = useNavigate();
  useEffect(() => {
    if (!selected || narrow) return;
    // 弹窗、菜单自己收 Esc（会 preventDefault）；正在打字时也不关
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (event.target instanceof Element && event.target.closest("input, textarea, select, [role=dialog], [role=menu]")) return;
      void navigate({ to: "/goals" });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, narrow, navigate]);
  if (narrow) return selected ? <Outlet /> : <Board />;
  return (
    <div className="flex h-full min-h-0">
      <div className="min-w-0 flex-1 overflow-y-auto">
        <Board selected={selected} />
      </div>
      {selected && (
        <aside aria-label={m.nav_goals()} className="w-[clamp(400px,38vw,560px)] shrink-0 overflow-y-auto border-l border-rule bg-surface max-[1180px]:fixed max-[1180px]:inset-y-0 max-[1180px]:right-0 max-[1180px]:z-20 max-[1180px]:shadow-[-16px_0_48px_rgb(0_0_0/0.3)]">
          <Outlet />
        </aside>
      )}
    </div>
  );
}

function Board({ selected }: { selected?: string }) {
  const list = useMatterList();
  const activity = useActivity(undefined, 1).data;
  const [creating, setCreating] = useState(false);
  const [showClosed, setShowClosed] = useState(false);
  const board = boardOf(list.data?.matters ?? []);
  const live = new Map(activity?.tracked.items.map((row) => [row.matter.id, row]));
  const asks = new Map(list.data?.asks?.map((ask) => [ask.matter, ask]));
  const card = (item: Item) => <ItemCard key={item.id} item={item} row={live.get(item.id)} ask={asks.get(item.id)} selected={item.id === selected} />;
  const open = BOARD_COLUMNS.reduce((sum, column) => sum + board.columns[column].length, 0);
  return (
    <Page
      wide
      title={m.nav_goals()}
      actions={
        <div className="flex gap-2">
          {board.closed.length > 0 && (
            <Button aria-pressed={showClosed} className={cn("text-label narrow:h-11", showClosed ? "bg-active" : "text-muted")} onClick={() => setShowClosed(!showClosed)}>
              {m.activity_tab_done()} <span className="tabular-nums">{board.closed.length}</span>
            </Button>
          )}
          <Button className="text-label narrow:h-11" onClick={() => setCreating(true)}>
            <Icon name="plus" />
            {m.board_new()}
          </Button>
        </div>
      }
    >
      {list.isError ? (
        <BlockError message={m.goal_load_error({ message: errorText(list.error) })} onRetry={() => void list.refetch()} />
      ) : list.isPending ? (
        <SkeletonRows count={4} />
      ) : showClosed ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(240px,1fr))] gap-2.5">{board.closed.map(card)}</div>
      ) : open === 0 ? (
        <EmptyFrame>{m.board_empty()}</EmptyFrame>
      ) : (
        <div className="grid auto-cols-[minmax(220px,1fr)] grid-flow-col gap-4 overflow-x-auto pb-4 narrow:grid-flow-row narrow:auto-cols-auto narrow:gap-7">
          {BOARD_COLUMNS.map((column) => (
            <Column key={column} title={statusLabel(column)} count={board.columns[column].length} waiting={column === "needs_you"}>
              {board.columns[column].map(card)}
            </Column>
          ))}
        </div>
      )}
      <GoalNewDialog open={creating} onOpenChange={setCreating} />
    </Page>
  );
}

/** 一列；窄屏上几列竖着叠，空的不画。 */
function Column({ title, count, waiting, children }: { title: string; count: number; waiting: boolean; children: ReactNode }) {
  return (
    <section aria-label={title} className={cn("min-w-0 p-px", !count && "narrow:hidden")}>
      <h2 className="m-0 mb-2.5 flex items-center gap-2 px-1 text-label font-medium text-muted">
        <span className={cn(waiting && count > 0 && "text-pill-wait-ink")}>{title}</span>
        <span className="text-faint tabular-nums">{count}</span>
      </h2>
      <div className="flex flex-col gap-2.5">{children}</div>
    </section>
  );
}

/** 卡上的一句话：在等你就写问的是什么，有任务在跑写几个，否则写完成标准或说明。 */
function cardLine(item: Item, row?: ActivityItemRow, ask?: ItemAsk): { text: string; wait?: boolean } {
  if (item.status === "needs_you") return { text: ask?.question.body ?? m.goal_display_needs_you(), wait: true };
  if (row?.attached_live) return { text: m.board_live({ count: row.attached_count }) };
  return { text: item.done_means || firstLine(item.description) };
}

function ItemCard({ item, row, ask, selected }: { item: Item; row?: ActivityItemRow; ask?: ItemAsk; selected: boolean }) {
  const bot = useBotIndex()(item.assignee);
  const line = cardLine(item, row, ask);
  return (
    <Link
      to="/goals/$id"
      params={{ id: item.id }}
      aria-current={selected ? "true" : undefined}
      className={cn("block min-w-0 rounded-card bg-card px-4 py-3.5 text-text no-underline shadow-ring transition-colors hover:bg-hover-on-white", selected && "bg-active hover:bg-active")}
    >
      <span className={cn("line-clamp-2 text-read leading-5.5 font-medium [overflow-wrap:anywhere]", item.status === "canceled" && "text-muted line-through")}>{item.title}</span>
      {line.text && <span className={cn("mt-1 line-clamp-2 text-label leading-5 [overflow-wrap:anywhere]", line.wait ? "text-pill-wait-ink" : "text-muted")}>{line.text}</span>}
      <span className="mt-2 flex min-w-0 items-center gap-1.5 text-small text-faint">
        {item.number ? <span className="tabular-nums">#{item.number}</span> : null}
        <span className="min-w-0 flex-1 truncate">{bot?.name}</span>
        <When iso={item.closed_at ?? item.updated_at} />
      </span>
    </Link>
  );
}

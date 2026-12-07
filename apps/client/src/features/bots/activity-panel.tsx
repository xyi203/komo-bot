import { keys, runAutomation, useBotActivity, useMatterList, useSuggestions } from "@komo/api";
import type { AutomationSummary, BotRow, InterventionSummary, TaskSummary } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { AskCard } from "@/features/goals/ask-card";
import { displayLabel, displayTone, formatWhen, isTracked, serverText, taskLabel } from "@/features/goals/model";
import { Pill } from "@/features/goals/parts";
import { PanelShell, panelNavClass } from "@/features/process/panel-shell";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { SuggestionCard } from "./suggestion-card";

/** 一块默认放几条，多的点"更多"展开（没有完整视图可去的块用它）。 */
const SHOWN = 4;

/**
 * 聊天旁的活动面板（docs/lean.md §9.7）：从上到下 Needs you → Items → 建议 → Automations → Workers。
 * 每块复用已有的东西——问题卡（`AskCard`）、事项清单（`/v1/matters`）、建议卡、automation 清单、任务清单；Items 与 Automations
 * 点"全部"进完整视图（`/goals`、`/automations`；其中 Automations 也在图标栏 Bots 下方直达）。事项属于操作者本人，不分 bot；
 * 其余几块只放归这个 bot 的（`GET /v1/bots/{id}/activity`）。
 */
export function ActivityPanel({ bot, onClose }: { bot: BotRow; onClose: () => void }) {
  const activity = useBotActivity(bot.id);
  const data = activity.data;
  return (
    <PanelShell label={m.activity_title()}>
      <header className="flex h-14 shrink-0 items-center gap-2 pr-3 pl-4 max-[900px]:pr-1.5">
        <h2 className="m-0 flex-1 text-body font-medium">{m.activity_title()}</h2>
        <button type="button" aria-label={m.activity_close()} title={m.activity_close()} onClick={onClose} className={panelNavClass}>
          <Icon name="x" />
        </button>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 pb-6">
        {activity.isError && <p className="mb-4 text-label text-negative">{m.activity_error({ message: errorText(activity.error) })}</p>}
        <NeedsYou asks={data?.asks ?? []} interventions={data?.interventions ?? []} loading={!data && activity.isPending} />
        <ItemsBlock />
        <SuggestionsBlock bot={bot.id} />
        <AutomationsBlock automations={data?.automations ?? []} loading={!data && activity.isPending} />
        <WorkersBlock workers={data?.workers ?? []} loading={!data && activity.isPending} />
      </div>
    </PanelShell>
  );
}

function Block({
  title,
  count,
  all,
  empty,
  children,
}: {
  title: string;
  count: number;
  /** 完整视图的链接文字与去处；没有就不画。 */
  all?: ReactNode;
  /** 没有内容时的一句话；有内容时给 `children`。 */
  empty?: string;
  children?: ReactNode;
}) {
  return (
    <section aria-label={title} className="mt-5 first:mt-1">
      <div className="mb-1.5 flex items-baseline gap-2">
        <h3 className="m-0 text-label font-semibold">
          {title}
          {count > 0 && <span className="ml-1.5 font-normal text-muted tabular-nums">{count}</span>}
        </h3>
        {all && <span className="ml-auto text-small">{all}</span>}
      </div>
      {count === 0 ? <p className="m-0 text-small leading-4.5 text-faint">{empty}</p> : children}
    </section>
  );
}

const allLink = "text-muted no-underline hover:text-text hover:underline hover:underline-offset-3";
const rowLink =
  "flex min-w-0 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5 text-text no-underline transition-colors hover:bg-hover";

/** 超过 `SHOWN` 条的块：默认只列前几条，"更多 / 收起"在块底下。 */
function Folded<T>({ items, render }: { items: readonly T[]; render: (item: T) => ReactNode }) {
  const [open, setOpen] = useState(false);
  const shown = open ? items : items.slice(0, SHOWN);
  return (
    <>
      {shown.map(render)}
      {items.length > SHOWN && (
        <button type="button" onClick={() => setOpen(!open)} className="mt-1 cursor-pointer px-2 text-small text-muted hover:text-text">
          {open ? m.activity_less() : m.activity_more({ count: items.length - SHOWN })}
        </button>
      )}
    </>
  );
}

function NeedsYou({ asks, interventions, loading }: { asks: { matter: string; title: string; question: Parameters<typeof AskCard>[0]["question"] }[]; interventions: InterventionSummary[]; loading: boolean }) {
  const count = asks.length + interventions.length;
  return (
    <Block title={m.activity_needs_you()} count={count} empty={loading ? m.sessions_loading() : m.activity_needs_you_empty()}>
      <ul className="m-0 flex list-none flex-col gap-2.5 p-0">
        {asks.map((ask) => (
          <li key={`${ask.matter}:${ask.question.id}`}>
            <Link to="/goals/$id" params={{ id: ask.matter }} className="mb-1 block truncate px-0.5 text-small text-muted no-underline hover:text-text">
              {ask.title}
            </Link>
            <AskCard matter={ask.matter} question={ask.question} />
          </li>
        ))}
        {interventions.map((intervention) => (
          <li key={intervention.handle} className="rounded-control bg-raised px-3 py-2.5 shadow-ring">
            <p className="m-0 text-label leading-5 [overflow-wrap:anywhere]">{intervention.question}</p>
            <Link
              to="/sessions/$sessionId"
              params={{ sessionId: intervention.session }}
              className="mt-1.5 inline-block text-small text-muted underline underline-offset-2 hover:text-text"
            >
              {m.activity_answer_in_chat()}
            </Link>
          </li>
        ))}
      </ul>
    </Block>
  );
}

/** Items：追踪中的事项，要你回答的在前。事项属于操作者本人，不分 bot。 */
function ItemsBlock() {
  const list = useMatterList().data;
  const status = list?.status ?? {};
  const rank = (id: string) => (status[id]?.display === "needs_you" ? 0 : status[id]?.no_wake ? 1 : 2);
  const tracked = (list?.matters ?? []).filter(isTracked).sort((a, b) => rank(a.id) - rank(b.id));
  return (
    <Block
      title={m.activity_items()}
      count={tracked.length}
      empty={list ? m.activity_items_empty() : m.sessions_loading()}
      all={
        <Link to="/goals" className={allLink}>
          {m.activity_all()}
        </Link>
      }
    >
      <Folded
        items={tracked}
        render={(item) => {
          const state = status[item.id];
          return (
            <Link key={item.id} to="/goals/$id" params={{ id: item.id }} className={rowLink}>
              <span className="min-w-0 flex-1 truncate">{item.title}</span>
              {state && (
                <Pill tone={displayTone(state)} className="max-[600px]:hidden">
                  {state.no_wake ? m.goal_no_wake() : displayLabel(state.display)}
                </Pill>
              )}
            </Link>
          );
        }}
      />
    </Block>
  );
}

function SuggestionsBlock({ bot }: { bot: string }) {
  const suggestions = useSuggestions(bot).data?.suggestions ?? [];
  return (
    <Block title={m.activity_suggestions()} count={suggestions.length} empty={m.activity_suggestions_empty()}>
      <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
        <Folded items={suggestions} render={(suggestion) => <SuggestionCard key={suggestion.id} suggestion={suggestion} />} />
      </ul>
    </Block>
  );
}

/** 这条 automation 能不能"现在跑"：一次性的不行（到点才叫醒那个会话）；主动看看叫"现在看"。 */
const runnable = (automation: AutomationSummary) => automation.kind !== "once";
const isLookAround = (automation: AutomationSummary) => automation.id.startsWith("look-around:");

function AutomationsBlock({ automations, loading }: { automations: AutomationSummary[]; loading: boolean }) {
  return (
    <Block
      title={m.activity_automations()}
      count={automations.length}
      empty={loading ? m.sessions_loading() : m.activity_automations_empty()}
      all={
        <Link to="/automations" className={allLink}>
          {m.activity_all()}
        </Link>
      }
    >
      <Folded items={automations} render={(automation) => <AutomationRow key={automation.id} automation={automation} />} />
    </Block>
  );
}

function AutomationRow({ automation }: { automation: AutomationSummary }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      const reply = await runAutomation(automation.id);
      showToast(reply.text);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.automations }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.sessions.all }),
      ]);
    } catch (error) {
      showToast(serverText(error));
    }
    setBusy(false);
  };
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-inner px-2 py-1.5 text-label leading-5">
      <span className="min-w-0 flex-1">
        <span className="block truncate">{automation.title}</span>
        <span className="block truncate text-small leading-4.5 text-muted">{automation.next ? formatWhen(automation.next) : m.activity_no_next()}</span>
      </span>
      {runnable(automation) && (
        <Button size="sm" disabled={busy} onClick={() => void run()}>
          {isLookAround(automation) ? m.activity_look_now() : m.activity_run_now()}
        </Button>
      )}
    </div>
  );
}

function WorkersBlock({ workers, loading }: { workers: TaskSummary[]; loading: boolean }) {
  return (
    <Block title={m.activity_workers()} count={workers.length} empty={loading ? m.sessions_loading() : m.activity_workers_empty()}>
      <Folded
        items={workers}
        render={(worker) => (
          <Link key={worker.session} to="/sessions/$sessionId" params={{ sessionId: worker.session }} className={rowLink}>
            <span className="min-w-0 flex-1 truncate">{worker.title || `#${worker.handle}`}</span>
            <span className="shrink-0 text-small text-muted">{taskLabel(worker, false)}</span>
          </Link>
        )}
      />
    </Block>
  );
}

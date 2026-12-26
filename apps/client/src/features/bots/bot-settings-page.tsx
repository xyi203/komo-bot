import { deleteBot, keys, setLookAround, setTidyUp, updateBot, useBot, useBotRecall, useMemoryStatus, useModels } from "@komo/api";
import type { BotDetail, LookAroundFrequency, MemoryRecallHit } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useEffect, useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { CardRow, NativeSelect, SettingsCard, Switch, TextInput } from "@/features/settings/controls";
import { openSettings } from "@/features/settings/store";
import { FormError, Hint, listClass, Notice, rowClass, Section } from "@/features/items/parts";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { kindName, scopeName } from "./memory";
import { MemoryDoc, OnDemandSection, SharedSummary, WholeDocEditor } from "./memory-docs";
import { isSandbox, SANDBOXES, sandboxHint, sandboxLabel, type Sandbox } from "./model";
import { closeBotPanel } from "./bot-panel-store";

function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(id);
  }, [value, ms]);
  return settled;
}

/**
 * bot 面板（docs/redesign-product.md §4.3）的「设置」标签（docs/lean.md §9.7、§9.8）：名字（可编辑，不改 uuid 与目录）、模型、effort、沙箱档位；
 * 主动看看与 Tidy-up 用开关；不是默认 bot 的最后是删除。版式照设置弹窗：一行一项，名字与说明在左、控件在右。接口调用同原来的 bot 设置页。
 */
export function BotSettingsTab({ id }: { id: string }) {
  const bot = useBot(id);
  if (bot.isError) return <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />;
  if (!bot.data) return <SkeletonRows count={4} />;
  return (
    <>
      <DefinitionForm key={JSON.stringify([bot.data.name, bot.data.model, bot.data.effort ?? "", bot.data.sandbox])} detail={bot.data} />
      <ProactiveSection detail={bot.data} />
      <PeersSection key={JSON.stringify([bot.data.card, bot.data.bot_messages_per_day])} detail={bot.data} />
      {!bot.data.default && <DeleteSection id={id} />}
    </>
  );
}

const docTab =
  "h-8 rounded-full px-3.5 text-label text-muted transition-colors hover:text-text data-[state=active]:bg-thumb data-[state=active]:text-text data-[state=active]:shadow-[0_0_0_1px_var(--color-border)]";

/**
 * bot 面板的「记忆」标签：**记忆归 bot**（docs/memory-redesign.md §9）。`SOUL.md` 与 `MEMORY.md` 用标签页切换（MEMORY.md 上面是每次都带的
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

// ---- 定义 ----

function DefinitionForm({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const models = useModels().data ?? [];
  const [name, setName] = useState(detail.name);
  const [model, setModel] = useState(detail.model);
  const [effort, setEffort] = useState(detail.effort ?? "");
  const [sandbox, setSandbox] = useState<Sandbox>(isSandbox(detail.sandbox) ? detail.sandbox : "full");
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [saved, setSaved] = useState(false);
  const chosenModel = models.find((entry) => entry.id === model);
  const effortChoices = chosenModel?.efforts ?? [];
  const dirty =
    name.trim() !== detail.name.trim() ||
    model !== detail.model ||
    effort !== (detail.effort ?? "") ||
    sandbox !== detail.sandbox;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!dirty || busy) return;
    setBusy(true);
    setFail("");
    setSaved(false);
    try {
      await updateBot(detail.id, { name: name.trim(), model, effort, sandbox });
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.bot(detail.id) }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
      setSaved(true);
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  return (
    <form onSubmit={(event) => void submit(event)}>
      <SettingsCard className="pt-0">
        <CardRow
          title={<label htmlFor="bs-name">{m.bots_field_name()}</label>}
          desc={<span id="bs-name-hint">{m.bots_field_name_hint()}</span>}
          control={
            <TextInput
              id="bs-name"
              value={name}
              required
              maxLength={60}
              onChange={(event) => setName(event.target.value)}
              aria-describedby="bs-name-hint"
              className="w-55 max-[600px]:w-auto max-[600px]:flex-1"
            />
          }
        />
      </SettingsCard>
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-model">{m.bots_field_model()}</label>}
          control={
            <NativeSelect
              id="bs-model"
              value={model}
              onChange={(event) => {
                const next = event.target.value;
                setModel(next);
                const supported = models.find((entry) => entry.id === next)?.efforts ?? [];
                if (effort && !supported.includes(effort)) setEffort("");
              }}
            >
              {models.map((entry) => (
                <option key={entry.id} value={entry.id}>
                  {entry.name || entry.id}
                </option>
              ))}
              {model && !models.some((entry) => entry.id === model) && <option value={model}>{model}</option>}
            </NativeSelect>
          }
        />
      </SettingsCard>
      {(effortChoices.length > 0 || effort !== "") && (
        <SettingsCard>
          <CardRow
            title={<label htmlFor="bs-effort">{m.bots_field_effort()}</label>}
            control={
              <NativeSelect id="bs-effort" value={effort} onChange={(event) => setEffort(event.target.value)}>
                <option value="">{m.effort_default()}</option>
                {effortChoices.map((level) => (
                  <option key={level} value={level}>
                    {level}
                  </option>
                ))}
                {effort && !effortChoices.includes(effort) && <option value={effort}>{effort}</option>}
              </NativeSelect>
            }
          />
        </SettingsCard>
      )}
      <SettingsCard>
        <CardRow
          title={<label htmlFor="bs-sandbox">{m.bots_field_sandbox()}</label>}
          desc={sandboxHint(sandbox)}
          control={
            <NativeSelect id="bs-sandbox" value={sandbox} onChange={(event) => setSandbox(event.target.value as Sandbox)}>
              {SANDBOXES.map((value) => (
                <option key={value} value={value}>
                  {sandboxLabel(value)}
                </option>
              ))}
            </NativeSelect>
          }
        />
      </SettingsCard>
      {fail && <FormError>{fail}</FormError>}
      {saved && !dirty && <Notice>{m.bots_saved()}</Notice>}
      {dirty && (
        <div className="mt-4">
          <Button type="submit" variant="primary" disabled={busy}>
            {busy ? m.goal_schedule_saving() : m.matter_save()}
          </Button>
        </div>
      )}
    </form>
  );
}

// ---- 主动看看与 Tidy-up ----

function ProactiveSection({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [every, setEvery] = useState<LookAroundFrequency>(detail.look_around_every);
  const [weekdaysOnly, setWeekdaysOnly] = useState(detail.look_around_weekdays_only);
  const [focus, setFocus] = useState(detail.look_around_focus ?? "");
  const dirty = every !== detail.look_around_every || weekdaysOnly !== detail.look_around_weekdays_only || focus.trim() !== (detail.look_around_focus ?? "");

  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: keys.bot(detail.id) }),
      queryClient.invalidateQueries({ queryKey: keys.bots }),
      queryClient.invalidateQueries({ queryKey: keys.automations }),
    ]);
  const act = async (change: () => Promise<unknown>) => {
    setBusy(true);
    setFail("");
    try {
      await change();
      await refresh();
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  return (
    <Section title={m.bots_proactive()}>
      <SettingsCard className="pt-2">
        <CardRow
          inline
          title={m.bots_look_around()}
          desc={m.bots_look_around_hint()}
          control={
            <Switch
              checked={detail.look_around_enabled}
              disabled={busy}
              label={m.bots_look_around()}
              onChange={(next) => void act(() => setLookAround({ agent: detail.id, enabled: next }))}
            />
          }
        />
      </SettingsCard>
      {detail.look_around_enabled && (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (dirty && !busy) void act(() => setLookAround({ agent: detail.id, every, weekdays_only: weekdaysOnly, focus: focus.trim() }));
          }}
          className="border-b border-rule pb-4 pl-4 max-[600px]:pl-3 [&>section]:border-b-0 [&>section]:py-2.5"
        >
          <SettingsCard>
            <CardRow
              title={<label htmlFor="la-every">{m.automation_look_every()}</label>}
              control={
                <NativeSelect id="la-every" value={every} onChange={(event) => setEvery(event.target.value as LookAroundFrequency)}>
                  <option value="work-hours">{m.automation_look_work_hours()}</option>
                  <option value="2h">{m.automation_look_2h()}</option>
                  <option value="4h">{m.automation_look_4h()}</option>
                  <option value="twice-daily">{m.automation_look_twice_daily()}</option>
                  <option value="mornings">{m.automation_look_mornings()}</option>
                </NativeSelect>
              }
            />
          </SettingsCard>
          <SettingsCard>
            <CardRow
              inline
              title={m.automation_look_weekdays()}
              control={<Switch checked={weekdaysOnly} label={m.automation_look_weekdays()} onChange={setWeekdaysOnly} />}
            />
          </SettingsCard>
          <SettingsCard>
            <CardRow
              title={<label htmlFor="la-focus">{m.automation_look_focus()}</label>}
              control={
                <TextInput
                  id="la-focus"
                  value={focus}
                  onChange={(event) => setFocus(event.target.value)}
                  placeholder={m.automation_look_focus_hint()}
                  className="w-55 max-[600px]:w-auto max-[600px]:flex-1"
                />
              }
            />
          </SettingsCard>
          {dirty && (
            <div className="mt-2">
              <Button type="submit" variant="primary" disabled={busy}>
                {busy ? m.goal_schedule_saving() : m.matter_save()}
              </Button>
            </div>
          )}
        </form>
      )}
      <SettingsCard>
        <CardRow
          inline
          title={m.bots_tidy_up()}
          desc={m.bots_tidy_up_hint()}
          control={<Switch checked={detail.tidy_up} disabled={busy} label={m.bots_tidy_up()} onChange={(next) => void act(() => setTidyUp({ agent: detail.id, enabled: next }))} />}
        />
      </SettingsCard>
      {fail && <FormError>{fail}</FormError>}
    </Section>
  );
}

/**
 * 和别的 bot 来往（docs/redesign-bots.md §3）：接不接受别的 bot 的消息（开关，一改就生效）；
 * 「别的 bot 怎么看它」一行与每天最多发几条（改了才出保存）。
 */
function PeersSection({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const [card, setCard] = useState(detail.card ?? "");
  const [perDay, setPerDay] = useState(String(detail.bot_messages_per_day));
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const dirty = card.trim() !== (detail.card ?? "").trim() || Number(perDay) !== detail.bot_messages_per_day;

  const save = async (body: Parameters<typeof updateBot>[1]) => {
    setBusy(true);
    setFail("");
    try {
      await updateBot(detail.id, body);
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.bot(detail.id) }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!dirty || busy) return;
    void save({ card: card.trim(), bot_messages_per_day: Number(perDay) });
  };

  return (
    <Section title={m.bots_peers_title()}>
      <SettingsCard>
        <CardRow
          inline
          title={m.bots_accept_messages()}
          desc={m.bots_accept_messages_hint()}
          control={
            <Switch
              checked={detail.accept_bot_messages}
              disabled={busy}
              label={m.bots_accept_messages()}
              onChange={(next) => void save({ accept_bot_messages: next })}
            />
          }
        />
      </SettingsCard>
      <form onSubmit={submit}>
        <SettingsCard>
          <CardRow
            title={<label htmlFor="bs-card">{m.bots_card()}</label>}
            desc={<span id="bs-card-hint">{m.bots_card_hint()}</span>}
            control={
              <TextInput
                id="bs-card"
                value={card}
                maxLength={120}
                onChange={(event) => setCard(event.target.value)}
                aria-describedby="bs-card-hint"
                className="w-55 max-[600px]:w-auto max-[600px]:flex-1"
              />
            }
          />
        </SettingsCard>
        <SettingsCard>
          <CardRow
            title={<label htmlFor="bs-per-day">{m.bots_per_day()}</label>}
            desc={<span id="bs-per-day-hint">{m.bots_per_day_hint()}</span>}
            control={
              <TextInput
                id="bs-per-day"
                type="number"
                min={1}
                max={500}
                required
                value={perDay}
                onChange={(event) => setPerDay(event.target.value)}
                aria-describedby="bs-per-day-hint"
                className="w-24"
              />
            }
          />
        </SettingsCard>
        {dirty && (
          <div className="mt-2">
            <Button type="submit" variant="primary" disabled={busy}>
              {busy ? m.goal_schedule_saving() : m.matter_save()}
            </Button>
          </div>
        )}
      </form>
      {fail && <FormError>{fail}</FormError>}
    </Section>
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

// ---- 删除 ----

/** 软删这个 bot：点两次才删；删完跳回列表首页（默认 bot）。默认 bot 不画这块。 */
function DeleteSection({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const remove = async () => {
    setBusy(true);
    setFail("");
    try {
      await deleteBot(id);
      // 先收起资料页：不收的话回到默认 bot 后，开着的是它的编辑页
      closeBotPanel();
      await queryClient.invalidateQueries({ queryKey: keys.bots });
      await navigate({ to: "/" });
      queryClient.removeQueries({ queryKey: keys.bot(id) });
    } catch (failure) {
      setFail(errorText(failure));
      setBusy(false);
    }
  };
  return (
    <Section title={m.bots_delete_title()}>
      <Hint className="mt-0 mb-2">{m.bots_delete_hint()}</Hint>
      {confirming ? (
        <div className="flex items-center gap-2">
          <Button variant="danger" size="sm" disabled={busy} onClick={() => void remove()}>
            {m.bots_delete_confirm()}
          </Button>
          <Button size="sm" disabled={busy} onClick={() => setConfirming(false)}>
            {m.cancel()}
          </Button>
        </div>
      ) : (
        <Button variant="danger" size="sm" onClick={() => setConfirming(true)}>
          {m.bots_delete()}
        </Button>
      )}
      {fail && <FormError>{fail}</FormError>}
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

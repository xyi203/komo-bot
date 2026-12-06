import { editBotMemory, keys, putBotSoul, setLookAround, setTidyUp, updateBot, useBot, useBotFiles, useBotRecall, useMemoryStatus, useModels } from "@komo/api";
import type { BotDetail, BotMemoryEdit, LookAroundFrequency, MemoryRecallHit } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useEffect, useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, Page, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/goals/model";
import { FormError, Hint, Input, Label, listClass, Notice, rowClass, Section, Select, Textarea, TextButton } from "@/features/goals/parts";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { kindName, scopeName } from "./memory";
import { isSandbox, SANDBOXES, sandboxHint, sandboxLabel, type Sandbox } from "./model";

function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(id);
  }, [value, ms]);
  return settled;
}

/**
 * 一个 bot 的设置（docs/lean.md §9.7、§9.8）：名字（可编辑，不改 uuid 与目录）、用途、模型、effort、沙箱档位；
 * 主动看看与 Tidy-up；**记忆归 bot**——`SOUL.md`、`MEMORY.md` 的查看与编辑，和按这个 bot 搜 Hindsight 都在这里。
 * `MEMORY.md` 不整份覆盖：加一行、忘掉一行、换一行三个动作，删与换走 `komo memory forget` 的语义，原行进 `memory/archive.md`。
 */
export function BotSettingsPage({ id }: { id: string }) {
  const bot = useBot(id);
  const titleName = bot.data?.name || id;
  const back = (
    <Link to="/bots/$id" params={{ id }} className="inline-flex h-8 items-center gap-1 text-label text-muted no-underline hover:text-text">
      <Icon name="left" className="size-3.5" />
      {m.bots_back_to_chat()}
    </Link>
  );
  useEffect(() => {
    document.title = `${m.bots_settings_title({ name: titleName })} · ${m.app_name()}`;
  }, [titleName]);
  return (
    <Page title={m.bots_settings_title({ name: titleName })} finding={bot.data?.purpose?.split("\n").find((line) => line.trim())} actions={back}>
      <div className="max-w-160">
        {bot.isError ? (
          <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />
        ) : !bot.data ? (
          <SkeletonRows count={4} />
        ) : (
          <>
            <DefinitionForm key={JSON.stringify([bot.data.name, bot.data.purpose, bot.data.model, bot.data.effort ?? "", bot.data.sandbox])} detail={bot.data} />
            <ProactiveSection detail={bot.data} />
            <SoulSection id={id} />
            <MemorySection id={id} />
            <RecallSection id={id} memory={bot.data.memory} />
          </>
        )}
      </div>
    </Page>
  );
}

// ---- 定义 ----

function DefinitionForm({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const models = useModels().data ?? [];
  const [name, setName] = useState(detail.name);
  const [purpose, setPurpose] = useState(detail.purpose ?? "");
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
    purpose.trim() !== (detail.purpose ?? "").trim() ||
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
      await updateBot(detail.id, { name: name.trim(), purpose: purpose.trim(), model, effort, sandbox });
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.bot(detail.id) }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
      setSaved(true);
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  return (
    <form onSubmit={(event) => void submit(event)}>
      <Label htmlFor="bs-name">{m.bots_field_name()}</Label>
      <Input id="bs-name" value={name} required maxLength={60} onChange={(event) => setName(event.target.value)} aria-describedby="bs-name-hint" />
      <Hint className="mt-1.5">
        <span id="bs-name-hint">{m.bots_field_name_hint()}</span>
      </Hint>
      <Label htmlFor="bs-purpose">{m.bots_field_purpose()}</Label>
      <Textarea id="bs-purpose" value={purpose} maxLength={8000} onChange={(event) => setPurpose(event.target.value)} placeholder={m.bots_field_purpose_placeholder()} />
      <Label htmlFor="bs-model">{m.bots_field_model()}</Label>
      <Select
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
      </Select>
      {(effortChoices.length > 0 || effort !== "") && (
        <>
          <Label htmlFor="bs-effort">{m.bots_field_effort()}</Label>
          <Select id="bs-effort" value={effort} onChange={(event) => setEffort(event.target.value)}>
            <option value="">{m.effort_default()}</option>
            {effortChoices.map((level) => (
              <option key={level} value={level}>
                {level}
              </option>
            ))}
            {effort && !effortChoices.includes(effort) && <option value={effort}>{effort}</option>}
          </Select>
        </>
      )}
      <Label htmlFor="bs-sandbox">{m.bots_field_sandbox()}</Label>
      <Select id="bs-sandbox" value={sandbox} onChange={(event) => setSandbox(event.target.value as Sandbox)}>
        {SANDBOXES.map((value) => (
          <option key={value} value={value}>
            {sandboxLabel(value)}
          </option>
        ))}
      </Select>
      <Hint>{sandboxHint(sandbox)}</Hint>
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
      <div className="flex items-center gap-3 py-2">
        <div className="min-w-0 flex-1">
          <p className="m-0 text-body font-medium">{m.bots_look_around()}</p>
          <p className="m-0 text-label leading-5 text-muted">{m.bots_look_around_hint()}</p>
        </div>
        <Button disabled={busy} onClick={() => void act(() => setLookAround({ agent: detail.id, enabled: !detail.look_around_enabled }))}>
          {detail.look_around_enabled ? m.bots_turn_off() : m.bots_turn_on()}
        </Button>
      </div>
      {detail.look_around_enabled && (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (dirty && !busy) void act(() => setLookAround({ agent: detail.id, every, weekdays_only: weekdaysOnly, focus: focus.trim() }));
          }}
          className="mb-2 border-t border-rule pt-3"
        >
          <Label htmlFor="la-every">{m.automation_look_every()}</Label>
          <Select id="la-every" value={every} onChange={(event) => setEvery(event.target.value as LookAroundFrequency)}>
            <option value="2h">{m.automation_look_2h()}</option>
            <option value="4h">{m.automation_look_4h()}</option>
            <option value="twice-daily">{m.automation_look_twice_daily()}</option>
            <option value="mornings">{m.automation_look_mornings()}</option>
          </Select>
          <label className="mt-3 flex cursor-pointer items-center gap-2 text-label">
            <input type="checkbox" checked={weekdaysOnly} onChange={(event) => setWeekdaysOnly(event.target.checked)} className="accent-primary" />
            {m.automation_look_weekdays()}
          </label>
          <Label htmlFor="la-focus">{m.automation_look_focus()}</Label>
          <Input id="la-focus" value={focus} onChange={(event) => setFocus(event.target.value)} placeholder={m.automation_look_focus_hint()} />
          {dirty && (
            <div className="mt-3">
              <Button type="submit" variant="primary" disabled={busy}>
                {busy ? m.goal_schedule_saving() : m.matter_save()}
              </Button>
            </div>
          )}
        </form>
      )}
      <div className="flex items-center gap-3 border-t border-rule py-2 pt-3">
        <div className="min-w-0 flex-1">
          <p className="m-0 text-body font-medium">{m.bots_tidy_up()}</p>
          <p className="m-0 text-label leading-5 text-muted">{m.bots_tidy_up_hint()}</p>
        </div>
        <Button disabled={busy} onClick={() => void act(() => setTidyUp({ agent: detail.id, enabled: !detail.tidy_up }))}>
          {detail.tidy_up ? m.bots_turn_off() : m.bots_turn_on()}
        </Button>
      </div>
      {fail && <FormError>{fail}</FormError>}
    </Section>
  );
}

// ---- SOUL.md ----

function SoulSection({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const files = useBotFiles(id);
  const loaded = files.data?.soul;
  const [text, setText] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [saved, setSaved] = useState(false);
  const value = text ?? loaded ?? "";
  const dirty = loaded !== undefined && value.trimEnd() !== loaded.trimEnd();

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!dirty || busy) return;
    setBusy(true);
    setFail("");
    setSaved(false);
    try {
      const next = await putBotSoul(id, value);
      queryClient.setQueryData(keys.botFiles(id), next);
      setText(undefined);
      setSaved(true);
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };

  return (
    <Section title="SOUL.md">
      <Hint className="mt-0 mb-2">{m.bots_soul_hint()}</Hint>
      {files.isError ? (
        <BlockError message={m.bots_files_error({ message: errorText(files.error) })} onRetry={() => void files.refetch()} />
      ) : loaded === undefined ? (
        <SkeletonRows count={2} className="h-9" />
      ) : (
        <form onSubmit={(event) => void save(event)}>
          <Textarea
            aria-label="SOUL.md"
            value={value}
            rows={8}
            maxLength={20000}
            onChange={(event) => {
              setText(event.target.value);
              setSaved(false);
            }}
            className="font-mono text-label"
            placeholder={m.bots_soul_placeholder()}
          />
          {fail && <FormError>{fail}</FormError>}
          {saved && !dirty && <Notice>{m.bots_saved()}</Notice>}
          {dirty && (
            <div className="mt-3 flex gap-2">
              <Button type="submit" variant="primary" disabled={busy}>
                {busy ? m.goal_schedule_saving() : m.matter_save()}
              </Button>
              <Button onClick={() => setText(undefined)}>{m.bots_discard()}</Button>
            </div>
          )}
        </form>
      )}
    </Section>
  );
}

// ---- MEMORY.md ----

/** `MEMORY.md` 里的一行是"一件事"：非空、不是标题（同 Gateway 的 `is_item`）；标题只是排版。 */
const isItem = (line: string) => line.trim() !== "" && !line.trim().startsWith("#");

function MemorySection({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const files = useBotFiles(id);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [adding, setAdding] = useState("");

  const apply = async (edit: BotMemoryEdit): Promise<boolean> => {
    setBusy(true);
    setFail("");
    try {
      queryClient.setQueryData(keys.botFiles(id), await editBotMemory(id, edit));
      setBusy(false);
      return true;
    } catch (error) {
      setFail(serverText(error));
      // 文件在这期间被 bot 自己改过：重取，让列表跟上
      void queryClient.invalidateQueries({ queryKey: keys.botFiles(id) });
      setBusy(false);
      return false;
    }
  };

  const lines = (files.data?.memory ?? "").split("\n");
  const items = lines.filter(isItem).length;
  return (
    <Section title="MEMORY.md" count={files.data ? items : undefined}>
      <Hint className="mt-0 mb-2">{m.bots_memory_hint()}</Hint>
      {files.isError ? (
        <BlockError message={m.bots_files_error({ message: errorText(files.error) })} onRetry={() => void files.refetch()} />
      ) : !files.data ? (
        <SkeletonRows count={3} className="h-9" />
      ) : (
        <>
          {items === 0 && <EmptyFrame>{m.bots_memory_empty()}</EmptyFrame>}
          <ul className={cn(listClass, "m-0 list-none p-0")}>
            {lines.map((line, index) =>
              isItem(line) ? (
                <MemoryLine key={`${index}:${line}`} line={line.trim()} busy={busy} onForget={() => apply({ op: "forget", line: line.trim() })} onReplace={(text) => apply({ op: "replace", line: line.trim(), text })} />
              ) : line.trim() ? (
                <li key={`${index}:${line}`} className="list-none pt-3 pb-1 text-small font-semibold text-muted">
                  {line.trim().replace(/^#+\s*/, "")}
                </li>
              ) : null,
            )}
          </ul>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              if (adding.trim() && !busy) void apply({ op: "add", text: adding.trim() }).then((ok) => ok && setAdding(""));
            }}
            className="mt-3 flex gap-2"
          >
            <Input value={adding} maxLength={500} onChange={(event) => setAdding(event.target.value)} placeholder={m.bots_memory_add_placeholder()} aria-label={m.bots_memory_add()} />
            <Button type="submit" disabled={busy || !adding.trim()}>
              {m.bots_memory_add()}
            </Button>
          </form>
          {fail && <FormError>{fail}</FormError>}
        </>
      )}
    </Section>
  );
}

function MemoryLine({ line, busy, onForget, onReplace }: { line: string; busy: boolean; onForget: () => Promise<boolean>; onReplace: (text: string) => Promise<boolean> }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(line);
  const [sure, setSure] = useState(false);
  if (editing) {
    return (
      <li className={cn(rowClass, "list-none")}>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (text.trim() && text.trim() !== line && !busy) void onReplace(text.trim()).then((ok) => ok && setEditing(false));
          }}
          className="flex gap-2"
        >
          <Input value={text} maxLength={500} autoFocus onChange={(event) => setText(event.target.value)} aria-label={m.bots_memory_edit()} />
          <Button type="submit" variant="primary" disabled={busy || !text.trim() || text.trim() === line}>
            {m.matter_save()}
          </Button>
          <Button
            onClick={() => {
              setText(line);
              setEditing(false);
            }}
          >
            {m.cancel()}
          </Button>
        </form>
      </li>
    );
  }
  return (
    <li className={cn(rowClass, "grid list-none grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3")}>
      <span className="leading-6 [overflow-wrap:anywhere]">{line}</span>
      <span className="flex items-center gap-3 pt-0.5">
        <TextButton tone="quiet" disabled={busy} onClick={() => setEditing(true)}>
          {m.bots_memory_edit()}
        </TextButton>
        <TextButton
          tone="danger"
          disabled={busy}
          onClick={() => {
            if (sure) void onForget();
            else setSure(true);
          }}
          onBlur={() => setSure(false)}
        >
          {sure ? m.bots_memory_forget_sure() : m.bots_memory_forget()}
        </TextButton>
      </span>
    </li>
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

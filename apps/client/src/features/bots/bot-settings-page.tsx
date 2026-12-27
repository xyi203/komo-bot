import { deleteBot, keys, setLookAround, setTidyUp, updateBot, useBot, useBots, useModels } from "@komo/api";
import type { BotDetail, LookAroundFrequency } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { FormError, Notice } from "@/features/items/parts";
import { roundButton } from "@/features/process/panel-shell";
import { CardRow, Group, NativeSelect, SettingsCard, Switch, TextInput } from "@/features/settings/controls";
import { openSettings } from "@/features/settings/store";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { closeBotPanel } from "./bot-panel-store";
import { assignFaces, FACE_COLOR } from "./face";
import { BotUsage } from "./bot-usage";
import { isSandbox, SANDBOXES, sandboxHint, sandboxLabel, type Sandbox } from "./model";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";

/**
 * 一个 bot 的设置页（`/bots/$id/settings`，docs/web.md §20），从资料页左上角的齿轮进来：顶上一条它颜色的底、头像和名字，
 * 下面一节一张卡：基本（名字、模型、effort、沙箱）、连接、主动看看与整理、和别的 bot 来往、用量、删除（默认 bot 没有），
 * 最后是「排查问题」：平时用不到的执行步骤、运行记录、最近往来。
 */
export function BotSettingsPage({ id }: { id: string }) {
  const bot = useBot(id);
  const bots = useBots().data?.bots;
  // 顶上那条底色取它那张脸的颜色，压暗
  const color = FACE_COLOR[assignFaces(bots ?? []).get(id) ?? "bubble"];
  const close = useRef<HTMLAnchorElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented && !document.querySelector('[role="dialog"]')) close.current?.click();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return (
    <div className="relative min-h-full pb-[max(3rem,var(--safe-bottom))]">
      <div aria-hidden="true" className="h-36 bg-card narrow:h-28" style={{ backgroundImage: `linear-gradient(120deg, color-mix(in oklab, ${color} 55%, #101012), color-mix(in oklab, ${color} 16%, #101012))` }} />
      <Link ref={close} to="/bots/$id" params={{ id }} aria-label={m.bot_settings_close()} title={m.bot_settings_close()} className={cn(roundButton, "fixed top-[max(0.75rem,env(safe-area-inset-top))] right-3 narrow:right-4 z-20 grid place-items-center")}>
        <Icon name="x" className="size-4.5" />
      </Link>
      <div className="mx-auto max-w-200 px-8 max-[600px]:px-4">
        {bot.isError ? (
          <BlockError message={m.bots_error({ message: errorText(bot.error) })} onRetry={() => void bot.refetch()} />
        ) : !bot.data ? (
          <SkeletonRows count={4} />
        ) : (
          <>
            <BotAvatar bot={bot.data} size="xl" className="-mt-11" />
            <h1 className="mt-3 mb-0 text-page-title font-semibold break-words">{bot.data.name}</h1>
            {bot.data.card && <p className="mt-1 mb-0 text-body text-muted">{bot.data.card}</p>}
            <DefinitionForm key={JSON.stringify([bot.data.name, bot.data.model, bot.data.effort ?? "", bot.data.sandbox])} detail={bot.data} />
            <Group title={m.settings_sec_connect()}>
              <SettingsCard>
                <CardRow
                  inline
                  title={m.bot_connect_shared()}
                  desc={m.bot_connect_shared_hint()}
                  control={
                    <Button size="sm" className="narrow:h-11" onClick={() => openSettings("connect")}>
                      {m.bot_connect_manage()}
                    </Button>
                  }
                />
              </SettingsCard>
            </Group>
            <ProactiveSection detail={bot.data} />
            <PeersSection key={bot.data.bot_messages_per_day} detail={bot.data} />
            <Group title={m.bot_usage_title()}>
              <BotUsage botId={id} />
            </Group>
            {!bot.data.default && <DeleteSection id={id} />}
            <Group title={m.bot_trouble()} hint={m.bot_trouble_hint()}>
              <Link to="/bots/$id" params={{ id }} hash="steps" className={cn(troubleRow, "border-b border-rule no-underline")}>
                <span className="flex-1">{m.bot_trouble_steps()}</span>
                <Icon name="right" className="size-3.5 text-faint" />
              </Link>
              <Reveal title={m.bg_runs_tab()}>
                <RunRecords id={id} />
              </Reveal>
              <Reveal title={m.bot_mail_recent()}>
                <RecentMail id={id} />
              </Reveal>
            </Group>
          </>
        )}
      </div>
    </div>
  );
}

const troubleRow = "flex min-h-13 w-full cursor-pointer items-center gap-3 text-left text-read text-text";

/** 收着的一行，点开才挂内容（也才去取）。 */
function Reveal({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-b border-rule last:border-b-0">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={troubleRow}>
        <span className="flex-1">{title}</span>
        <Icon name={open ? "chev-up" : "down"} className="size-3.5 text-faint" />
      </button>
      {open && <div className="-mx-2 pb-4">{children}</div>}
    </div>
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
    <Group title={m.bot_settings_basic()}>
    <form onSubmit={(event) => void submit(event)}>
      <SettingsCard>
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
    </Group>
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
    <Group title={m.bots_proactive()}>
      <SettingsCard>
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
    </Group>
  );
}

/**
 * 和别的 bot 来往（docs/redesign-bots.md §3）：接不接受别的 bot 的消息（开关，一改就生效）；
 * 每天最多发几条（改了才出保存）。别的 bot 怎么看它写在资料页的简介里。
 */
function PeersSection({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const [perDay, setPerDay] = useState(String(detail.bot_messages_per_day));
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const dirty = Number(perDay) !== detail.bot_messages_per_day;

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
    void save({ bot_messages_per_day: Number(perDay) });
  };

  return (
    <Group title={m.bots_peers_title()}>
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
    </Group>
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
    <Group title={m.bots_delete_title()}>
      <p className="m-0 pt-4 pb-3 text-label leading-5 text-muted">{m.bots_delete_hint()}</p>
      {confirming ? (
        <div className="flex items-center gap-2 pb-5">
          <Button variant="danger" size="sm" disabled={busy} onClick={() => void remove()}>
            {m.bots_delete_confirm()}
          </Button>
          <Button size="sm" disabled={busy} onClick={() => setConfirming(false)}>
            {m.cancel()}
          </Button>
        </div>
      ) : (
        <Button variant="danger" size="sm" className="mb-5" onClick={() => setConfirming(true)}>
          {m.bots_delete()}
        </Button>
      )}
      {fail && <FormError>{fail}</FormError>}
    </Group>
  );
}

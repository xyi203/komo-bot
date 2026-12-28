import { deleteBot, keys, setLookAround, setTidyUp, updateBot, useBot, useBots, useModels } from "@komo/api";
import type { BotDetail, LookAroundFrequency } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { pillTab, Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { serverText } from "@/features/items/model";
import { FormError, Notice } from "@/features/items/parts";
import { roundButton } from "@/features/process/panel-shell";
import { CardRow, Group, NativeSelect, SettingsCard, Switch, TextInput } from "@/features/settings/controls";
import { openSettings } from "@/features/settings/store";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { BotAvatar } from "./bot-avatar";
import { BotMemoryTab } from "./bot-memory";
import { closeBotPanel } from "./bot-panel-store";
import { assignFaces, FACE_COLOR } from "./face";
import { BotUsage } from "./bot-usage";
import { isSandbox, SANDBOXES, sandboxHint, sandboxLabel, type Sandbox } from "./model";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";

/**
 * 一个 bot 的设置页（`/bots/$id/settings`，docs/web.md §2），从资料页左上角的齿轮进来：顶上一条它颜色的底、头像和名字，
 * 下面两个标签：「设置」是基本、主动、连接三张卡，其余收在「更多设置」里；「记忆」是它的 SOUL.md、MEMORY.md 和 Hindsight 搜索。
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
            <Tabs defaultValue="settings" className="mt-5">
              <TabsList aria-label={m.bot_settings_open()} className="-ml-2 gap-1">
                <TabsTrigger value="settings" className={pillTab}>
                  {m.bot_settings_open()}
                </TabsTrigger>
                <TabsTrigger value="memory" className={pillTab}>
                  {m.bot_panel_tab_memory()}
                </TabsTrigger>
              </TabsList>
              <TabsContent value="settings" className="mt-7 outline-none">
                <BasicForm key={JSON.stringify([bot.data.name, bot.data.model, bot.data.effort ?? ""])} detail={bot.data} />
                <ProactiveSection detail={bot.data} />
                <Group
                  title={m.settings_sec_connect()}
                  action={
                    <button type="button" onClick={() => openSettings("connect")} className="relative cursor-pointer hover:text-text narrow:after:absolute narrow:after:-inset-3">
                      {m.nav_connect_apps()}
                    </button>
                  }
                >
                  <SettingsCard>
                    <CardRow title={m.bot_connect_shared()} />
                  </SettingsCard>
                </Group>
                <More detail={bot.data} />
              </TabsContent>
              <TabsContent value="memory" className="mt-7 outline-none [&>section:first-child]:mt-0">
                <BotMemoryTab id={id} />
              </TabsContent>
            </Tabs>
          </>
        )}
      </div>
    </div>
  );
}

/** 平时不用动的收在这里，点开才画：推理强度与沙箱、和别的 bot 来往、用量、排查问题、删除（默认 bot 没有）。 */
function More({ detail }: { detail: BotDetail }) {
  const [open, setOpen] = useState(false);
  const id = detail.id;
  return (
    <div className="mt-8">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex min-h-11 cursor-pointer items-center gap-2 px-5 text-label text-muted transition-colors hover:text-text max-[600px]:px-4">
        {m.bot_settings_more()}
        <Icon name={open ? "chev-up" : "down"} className="size-3.5" />
      </button>
      {open && (
        <div className="mt-3">
          <RunForm key={JSON.stringify([detail.model, detail.effort ?? "", detail.sandbox])} detail={detail} />
          <PeersSection key={detail.bot_messages_per_day} detail={detail} />
          <Group title={m.bot_usage_title()}>
            <BotUsage botId={id} />
          </Group>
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
          {!detail.default && <DeleteSection id={id} />}
        </div>
      )}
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

/** 存 bot 定义里的几项；`saved` 在改动存上后亮一下。 */
function useSaveBot(id: string) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [saved, setSaved] = useState(false);
  const save = async (body: Parameters<typeof updateBot>[1]) => {
    if (busy) return;
    setBusy(true);
    setFail("");
    setSaved(false);
    try {
      await updateBot(id, body);
      await Promise.all([queryClient.invalidateQueries({ queryKey: keys.bot(id) }), queryClient.invalidateQueries({ queryKey: keys.bots })]);
      setSaved(true);
    } catch (error) {
      setFail(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };
  return { busy, fail, saved, save };
}

/** 表单末尾：出错、存上了、或有改动时的保存按钮。 */
function SaveBar({ form, dirty }: { form: ReturnType<typeof useSaveBot>; dirty: boolean }) {
  return (
    <>
      {form.fail && <FormError>{form.fail}</FormError>}
      {form.saved && !dirty && <Notice>{m.bots_saved()}</Notice>}
      {dirty && (
        <div className="py-4">
          <Button type="submit" variant="primary" disabled={form.busy}>
            {form.busy ? m.goal_schedule_saving() : m.matter_save()}
          </Button>
        </div>
      )}
    </>
  );
}

function BasicForm({ detail }: { detail: BotDetail }) {
  const models = useModels().data ?? [];
  const form = useSaveBot(detail.id);
  const [name, setName] = useState(detail.name);
  const [model, setModel] = useState(detail.model);
  const dirty = name.trim() !== detail.name.trim() || model !== detail.model;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!dirty) return;
    // 换了模型，原来的推理强度新模型不认就清掉
    const efforts = models.find((entry) => entry.id === model)?.efforts ?? [];
    const drop = model !== detail.model && !!detail.effort && !efforts.includes(detail.effort);
    void form.save({ name: name.trim(), model, ...(drop && { effort: "" }) });
  };
  return (
    <Group title={m.bot_settings_basic()}>
      <form onSubmit={submit}>
        <SettingsCard>
          <CardRow
            title={<label htmlFor="bs-name">{m.bots_field_name()}</label>}
            control={<TextInput id="bs-name" value={name} required maxLength={60} onChange={(event) => setName(event.target.value)} className="w-55 max-[600px]:w-auto max-[600px]:flex-1" />}
          />
        </SettingsCard>
        <SettingsCard>
          <CardRow
            title={<label htmlFor="bs-model">{m.bots_field_model()}</label>}
            control={
              <NativeSelect id="bs-model" value={model} onChange={(event) => setModel(event.target.value)}>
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
        <SaveBar form={form} dirty={dirty} />
      </form>
    </Group>
  );
}

/** 推理强度（模型支持才有）与沙箱。 */
function RunForm({ detail }: { detail: BotDetail }) {
  const efforts = useModels().data?.find((entry) => entry.id === detail.model)?.efforts ?? [];
  const form = useSaveBot(detail.id);
  const [effort, setEffort] = useState(detail.effort ?? "");
  const [sandbox, setSandbox] = useState<Sandbox>(isSandbox(detail.sandbox) ? detail.sandbox : "full");
  const dirty = effort !== (detail.effort ?? "") || sandbox !== detail.sandbox;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (dirty) void form.save({ effort, sandbox });
  };
  return (
    <Group title={m.bot_settings_run()}>
      <form onSubmit={submit}>
        {(efforts.length > 0 || effort !== "") && (
          <SettingsCard>
            <CardRow
              title={<label htmlFor="bs-effort">{m.bots_field_effort()}</label>}
              control={
                <NativeSelect id="bs-effort" value={effort} onChange={(event) => setEffort(event.target.value)}>
                  <option value="">{m.effort_default()}</option>
                  {efforts.map((level) => (
                    <option key={level} value={level}>
                      {level}
                    </option>
                  ))}
                  {effort && !efforts.includes(effort) && <option value={effort}>{effort}</option>}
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
        <SaveBar form={form} dirty={dirty} />
      </form>
    </Group>
  );
}

// ---- 主动看看与 Tidy-up ----

/** 两个开关，一改就生效。主动看看的频率、仅工作日、关注重点和「立即跑」在定时页它自己的详情里。 */
function ProactiveSection({ detail }: { detail: BotDetail }) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const act = async (change: () => Promise<unknown>) => {
    setBusy(true);
    setFail("");
    try {
      await change();
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.bot(detail.id) }),
        queryClient.invalidateQueries({ queryKey: keys.bots }),
        queryClient.invalidateQueries({ queryKey: keys.automations }),
      ]);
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
          desc={
            detail.look_around_enabled ? (
              <Link to="/automations" hash={`look-around:${detail.id}`} className="relative text-muted no-underline hover:text-text narrow:after:absolute narrow:after:-inset-2">
                {LOOK_EVERY[detail.look_around_every]()} · {m.bot_look_adjust()}
              </Link>
            ) : (
              m.bots_look_around_hint()
            )
          }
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
      <SettingsCard>
        <CardRow
          inline
          title={m.au_tidy()}
          control={<Switch checked={detail.tidy_up} disabled={busy} label={m.au_tidy()} onChange={(next) => void act(() => setTidyUp({ agent: detail.id, enabled: next }))} />}
        />
      </SettingsCard>
      {fail && <FormError>{fail}</FormError>}
    </Group>
  );
}

const LOOK_EVERY: Record<LookAroundFrequency, () => string> = {
  "2h": m.automation_look_2h,
  "4h": m.automation_look_4h,
  "twice-daily": m.automation_look_twice_daily,
  mornings: m.automation_look_mornings,
  "work-hours": m.automation_look_work_hours,
};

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

import { deleteAutomation, keys, setAutomationEnabled, useBotActivity } from "@komo/api";
import type { AutomationSummary, BotRow } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { presetDraft } from "@/features/composer/draft";
import { serverText } from "@/features/items/model";
import { CardRow, Group, KeyValues, SettingsCard, Switch } from "@/features/settings/controls";
import { automationWhen } from "@/lib/cron-text";
import { errorText } from "@/lib/errors";
import { formatDateTime } from "@/lib/format";
import { useNarrow } from "@/lib/hooks";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";
import { PanelPage, PlaceRow, type PanelPlace } from "./bot-panel-page";
import { closeBotPanel } from "./bot-panel-store";

/** 内置的由后台默认跑，不列。 */
export const listed = (automations: readonly AutomationSummary[]) => automations.filter((automation) => !automation.builtin);
export const isOn = (automation: AutomationSummary) => automation.state === "active" || automation.state === "pending";

export const when = (automation: AutomationSummary) => `${automation.state === "paused" ? `${m.cron_paused()} · ` : ""}${automationWhen(automation)}`;

/** 新建定时：话先填进主对话的输入框，发不发由用户。 */
export function useNewAutomation(bot: BotRow) {
  const navigate = useNavigate();
  const narrow = useNarrow();
  return () => {
    presetDraft(bot.session, m.bot_panel_automation_draft());
    if (narrow) closeBotPanel();
    // 从别的对话过来时等主对话的输入框换上来再聚焦
    void navigate({ to: "/bots/$id", params: { id: bot.id } }).then(() => setTimeout(() => document.getElementById("composer-input")?.focus(), 100));
  };
}

/** 开关、删除一条定时；没改成弹一句。 */
export function useChangeAutomation(id: string) {
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const act = async (write: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await write();
      await Promise.all([keys.bots, keys.activity].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
    } catch (error) {
      showToast(m.bots_save_error({ message: serverText(error) }));
    }
    setBusy(false);
  };
  return { busy, turn: (on: boolean) => void act(() => setAutomationEnabled(id, on)), remove: () => void act(() => deleteAutomation(id)) };
}

/** 这个 bot 的定时，一行一条，点进去暂停、删除。新建直接跟 bot 说。 */
export function AutomationsPlace({ bot, onOpen, onBack }: { bot: BotRow; onOpen: (place: PanelPlace) => void; onBack: () => void }) {
  const activity = useBotActivity(bot.id);
  const ask = useNewAutomation(bot);
  return (
    <PanelPage title={m.bot_panel_automations()} onBack={onBack}>
      {activity.data ? (
        <Group>
          {listed(activity.data.automations).map((automation) => (
            <PlaceRow key={automation.id} icon="clock" title={automation.title} desc={when(automation)} onClick={() => onOpen({ at: "automation", id: automation.id })} />
          ))}
          <button type="button" onClick={ask} className="flex min-h-14 w-full cursor-pointer items-center gap-3 text-left text-read">
            <Icon name="plus" className="size-4.5 text-muted" />
            {m.automation_new_button()}
          </button>
        </Group>
      ) : (
        <p className="m-0 px-4 text-label text-faint">{activity.isError ? m.activity_error({ message: errorText(activity.error) }) : m.sessions_loading()}</p>
      )}
    </PanelPage>
  );
}

/** 一条定时：时间、下一次、开关、删除。只响一次的不能暂停。改时间和内容跟 bot 说。 */
export function AutomationPlace({ bot, id, onBack }: { bot: BotRow; id: string; onBack: () => void }) {
  const automations = useBotActivity(bot.id).data?.automations;
  const automation = automations?.find((row) => row.id === id);
  const { busy, turn, remove } = useChangeAutomation(id);
  const [sure, setSure] = useState(false);
  // 删掉了，或只响一次的响过了：回到清单
  const gone = !!automations && !automation;
  useEffect(() => {
    if (gone) onBack();
  }, [gone]);
  if (!automation) return null;
  return (
    <PanelPage title={m.bot_panel_automations()} onBack={onBack}>
      <h3 className="mt-0 mb-5 px-5 text-dialog-title font-semibold [overflow-wrap:anywhere] max-[600px]:px-4">{automation.title}</h3>
      <Group hint={m.automation_change_hint()}>
        {automation.kind === "every" && (
          <SettingsCard>
            <CardRow
              inline
              title={m.automation_on()}
              control={<Switch checked={isOn(automation)} disabled={busy} label={m.automation_on()} onChange={turn} />}
            />
          </SettingsCard>
        )}
        <KeyValues
          rows={[
            [m.automation_when(), automationWhen(automation)],
            !!automation.next && automation.kind === "every" && [m.automation_next(), formatDateTime(automation.next)],
          ]}
        />
      </Group>
      <div className="mt-6 flex gap-2 px-5 max-[600px]:px-4">
        <Button variant="danger" disabled={busy} className="narrow:h-11" onClick={() => (sure ? remove() : setSure(true))}>
          {sure ? m.goal_schedule_remove_sure() : m.automation_delete()}
        </Button>
        {sure && (
          <Button disabled={busy} className="narrow:h-11" onClick={() => setSure(false)}>
            {m.cancel()}
          </Button>
        )}
      </div>
    </PanelPage>
  );
}

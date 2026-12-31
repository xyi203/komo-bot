import { memoryProblem, useMemoryStatus } from "@komo/api";
import { useNavigate } from "@tanstack/react-router";
import { CardRow, Group, SettingsCard, TextButton } from "@/features/settings/controls";
import { m } from "@/paraglide/messages.js";
import { PanelPage, PlaceRow, type PanelPlace } from "./bot-panel-page";
import { RecentMail } from "./recent-mail";
import { RunRecords } from "./run-records";

/** 出了错才来看的：记忆服务连不上的原因、执行步骤、运行记录、和别的 bot 的往来。 */
export function TroublePlace({ id, onOpen, onBack }: { id: string; onOpen: (place: PanelPlace) => void; onBack: () => void }) {
  const navigate = useNavigate();
  const memory = useMemoryStatus();
  return (
    <PanelPage title={m.bot_trouble()} onBack={onBack}>
      {memoryProblem(memory.data) === "down" && (
        <Group>
          <SettingsCard>
            <CardRow
              title={m.memory_service_title()}
              desc={<span className="text-negative [overflow-wrap:anywhere]">{m.memory_service_down({ url: memory.data?.url ?? "", message: memory.data?.error ?? "" })}</span>}
              control={<TextButton onClick={() => void memory.refetch()}>{m.retry()}</TextButton>}
            />
          </SettingsCard>
        </Group>
      )}
      <Group>
        <PlaceRow icon="steps" title={m.bot_trouble_steps()} onClick={() => void navigate({ to: "/bots/$id", params: { id }, hash: "steps" })} />
        <PlaceRow icon="list" title={m.bg_runs_tab()} onClick={() => onOpen({ at: "runs" })} />
        <PlaceRow icon="mail" title={m.bot_mail_recent()} onClick={() => onOpen({ at: "mail" })} />
      </Group>
    </PanelPage>
  );
}

export function RunsPlace({ id, onBack }: { id: string; onBack: () => void }) {
  return (
    <PanelPage title={m.bg_runs_tab()} onBack={onBack}>
      <RunRecords id={id} />
    </PanelPage>
  );
}

export function MailPlace({ id, onBack }: { id: string; onBack: () => void }) {
  return (
    <PanelPage title={m.bot_mail_recent()} onBack={onBack}>
      <RecentMail id={id} />
    </PanelPage>
  );
}

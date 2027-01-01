import { useAcpAgents, useAcpCheck, useCheckAcpAgent, usePutAcpAgent } from "@komo/api";
import type { AcpAgentView } from "@komo/protocol";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { AddCard, CardRow, FormError, Group, KState, Panel, SettingsCard, Switch, TextButton } from "../controls";

/** 模型页里的外部 agent（docs/acp.md §1）：一行一个，开关、编辑；打开和保存之后当场试连一次。 */
export function AgentsGroup({ onEdit }: { onEdit: (agent: AcpAgentView | null) => void }) {
  return (
    <div className="mt-8">
      <Group title={m.agents_title()} hint={m.agents_hint()}>
        <Rows onEdit={onEdit} />
      </Group>
      <AddCard onClick={() => onEdit(null)}>
        <Icon name="plus" className="size-3.5" />
        {m.agents_add()}
      </AddCard>
    </div>
  );
}

function Rows({ onEdit }: { onEdit: (agent: AcpAgentView) => void }) {
  const agents = useAcpAgents();
  if (agents.isError) return <BlockError message={m.agents_load_error({ message: errorText(agents.error) })} onRetry={() => void agents.refetch()} />;
  if (!agents.data) return <SkeletonRows count={1} />;
  if (agents.data.agents.length === 0) {
    return (
      <Panel className="py-4">
        <p className="m-0 text-label text-muted">{m.agents_none()}</p>
      </Panel>
    );
  }
  return agents.data.agents.map((agent) => <Row key={agent.name} agent={agent} onEdit={() => onEdit(agent)} />);
}

function Row({ agent, onEdit }: { agent: AcpAgentView; onEdit: () => void }) {
  const put = usePutAcpAgent();
  const check = useCheckAcpAgent();
  const [failure, setFailure] = useState("");

  const toggle = async (enabled: boolean) => {
    setFailure("");
    try {
      await put.mutateAsync({ name: agent.name, body: { enabled } });
      if (enabled) void check(agent.name);
    } catch (error) {
      setFailure(m.connect_toggle_failed({ message: errorText(error) }));
    }
  };

  return (
    <SettingsCard>
      <CardRow
        inline
        title={agent.name}
        desc={
          <>
            <span className="block [overflow-wrap:anywhere]">{agent.description || <span className="font-mono">{agent.command}</span>}</span>
            {!agent.enabled && !agent.installed && <KState tone="warn">{m.agents_missing()}</KState>}
          </>
        }
        control={
          <>
            <Button size="sm" onClick={onEdit}>
              {m.models_edit()}
            </Button>
            <Switch checked={agent.enabled} label={agent.name} disabled={put.isPending} onChange={(next) => void toggle(next)} />
          </>
        }
      />
      {agent.enabled && <Check name={agent.name} />}
      {failure && <FormError>{failure}</FormError>}
    </SettingsCard>
  );
}

/** 试连的结果；没试过给一个「试一下」。 */
function Check({ name }: { name: string }) {
  const result = useAcpCheck(name);
  const check = useCheckAcpAgent();
  const problem = result.isError ? errorText(result.error) : result.data?.problem;
  return (
    <div className="mt-1.5 flex flex-wrap items-baseline gap-x-2.5">
      {result.isFetching ? (
        <KState>{m.agents_checking()}</KState>
      ) : problem ? (
        <p className="m-0 line-clamp-4 text-small leading-4.5 text-pill-wait-ink [overflow-wrap:anywhere]">{problem}</p>
      ) : (
        result.data && <KState tone="ok">{m.agents_ready()}</KState>
      )}
      {!result.isFetching && (problem || !result.data) && (
        <TextButton quiet className="text-small" onClick={() => void check(name)}>
          {m.agents_check()}
        </TextButton>
      )}
    </div>
  );
}

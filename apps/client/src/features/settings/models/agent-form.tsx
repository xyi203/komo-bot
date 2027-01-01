import { useAcpCheck, useCheckAcpAgent, usePutAcpAgent } from "@komo/api";
import type { AcpAgentView } from "@komo/protocol";
import { useId, useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { Field, FormError, KState, TextButton, TextInput } from "../controls";

/** 加或改一个外部 agent：名字、启动命令、说明、环境变量。存好就试连，结果写在列表那一行。 */
export function AgentForm({ agent, onDone }: { agent: AcpAgentView | null; onDone: () => void }) {
  const uid = useId();
  const put = usePutAcpAgent();
  const check = useCheckAcpAgent();
  const [name, setName] = useState(agent?.name ?? "");
  const [command, setCommand] = useState(agent?.command ?? "");
  const [description, setDescription] = useState(agent?.description ?? "");
  const [env, setEnv] = useState(agent?.env.join(" ") ?? "");
  const [models, setModels] = useState(agent?.models ?? []);
  const [failure, setFailure] = useState("");

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setFailure("");
    const id = name.trim();
    const enabled = agent ? agent.enabled : true;
    try {
      await put.mutateAsync({ name: id, body: { command, description, env: env.split(/[\s,，]+/).filter(Boolean), models, enabled } });
    } catch (error) {
      setFailure(errorText(error));
      return;
    }
    if (enabled) void check(id);
    onDone();
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="grid gap-3.5 pt-4">
      {!agent && (
        <Field label={m.agents_name()} htmlFor={`${uid}-name`}>
          <TextInput id={`${uid}-name`} required pattern="[A-Za-z0-9._\-]+" maxLength={64} value={name} onChange={(e) => setName(e.target.value)} placeholder="gemini" />
        </Field>
      )}
      <Field label={m.agents_command()} htmlFor={`${uid}-command`} hint={m.agents_command_hint()}>
        <TextInput id={`${uid}-command`} mono required autoCapitalize="off" autoCorrect="off" spellCheck={false} value={command} onChange={(e) => setCommand(e.target.value)} placeholder="gemini --acp" />
      </Field>
      <Field label={m.agents_about()} htmlFor={`${uid}-about`} hint={m.agents_about_hint()}>
        <TextInput id={`${uid}-about`} maxLength={200} value={description} onChange={(e) => setDescription(e.target.value)} />
      </Field>
      <Field label={m.agents_env()} htmlFor={`${uid}-env`} hint={m.agents_env_hint()}>
        <TextInput id={`${uid}-env`} mono autoCapitalize="off" autoCorrect="off" spellCheck={false} value={env} onChange={(e) => setEnv(e.target.value)} placeholder="GEMINI_API_KEY" />
      </Field>
      {agent && <ModelPicks name={agent.name} saved={agent.models} picked={models} onChange={setModels} />}
      {failure && <FormError className="mt-0">{failure}</FormError>}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="primary" disabled={put.isPending}>
          {put.isPending ? m.models_saving() : agent ? m.models_save() : m.models_add()}
        </Button>
        <Button onClick={onDone}>{m.cancel()}</Button>
      </div>
    </form>
  );
}

/** 它有哪些模型只有它自己知道，试连一次才列得出来；没试连时列存过的，取消了也留着好点回来。 */
function ModelPicks({ name, saved, picked, onChange }: { name: string; saved: string[]; picked: string[]; onChange: (next: string[]) => void }) {
  const result = useAcpCheck(name);
  const check = useCheckAcpAgent();
  const problem = result.isError ? errorText(result.error) : result.data?.problem;
  const known = [...new Set([...(result.data?.models ?? []), ...saved, ...picked])];
  const toggle = (id: string) => onChange(picked.includes(id) ? picked.filter((other) => other !== id) : [...picked, id]);
  return (
    <div className="grid gap-1.5" role="group" aria-label={m.agents_models()}>
      <div className="flex items-baseline justify-between gap-3">
        <span className="text-label font-medium text-text">{m.agents_models()}</span>
        {result.isFetching ? (
          <KState>{m.agents_checking()}</KState>
        ) : (
          <TextButton quiet className="text-small" onClick={() => void check(name)}>
            {m.agents_models_fetch()}
          </TextButton>
        )}
      </div>
      {known.length > 0 && (
        <div className="flex max-h-45 flex-wrap gap-1.5 overflow-y-auto p-px">
          {known.map((id) => (
            <button
              key={id}
              type="button"
              aria-pressed={picked.includes(id)}
              onClick={() => toggle(id)}
              className={cn(
                "inline-flex min-h-7 cursor-pointer items-center gap-1 rounded-full px-2.5 font-mono text-small shadow-ring",
                picked.includes(id) ? "bg-active" : "bg-card",
              )}
            >
              {picked.includes(id) && <Icon name="check" className="size-3" />}
              {id}
            </button>
          ))}
        </div>
      )}
      {problem && !result.isFetching && <p className="m-0 text-small text-pill-wait-ink [overflow-wrap:anywhere]">{problem}</p>}
      <p className="m-0 text-small leading-4.5 text-muted">{m.agents_models_hint()}</p>
    </div>
  );
}

import { useCheckAcpAgent, usePutAcpAgent } from "@komo/api";
import type { AcpAgentView } from "@komo/protocol";
import { useId, useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { Field, FormError, TextInput } from "../controls";

/** 加或改一个外部 agent：名字、启动命令、说明、环境变量。存好就试连，结果写在列表那一行。 */
export function AgentForm({ agent, onDone }: { agent: AcpAgentView | null; onDone: () => void }) {
  const uid = useId();
  const put = usePutAcpAgent();
  const check = useCheckAcpAgent();
  const [name, setName] = useState(agent?.name ?? "");
  const [command, setCommand] = useState(agent?.command ?? "");
  const [description, setDescription] = useState(agent?.description ?? "");
  const [env, setEnv] = useState(agent?.env.join(" ") ?? "");
  const [failure, setFailure] = useState("");

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setFailure("");
    const id = name.trim();
    const enabled = agent ? agent.enabled : true;
    try {
      await put.mutateAsync({ name: id, body: { command, description, env: env.split(/[\s,，]+/).filter(Boolean), enabled } });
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

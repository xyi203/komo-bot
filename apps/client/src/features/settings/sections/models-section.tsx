import {
  configKeys,
  deleteProvider,
  putProvider,
  useConfigEnv,
  useConfigModels,
  useDeleteAcpAgent,
} from "@komo/api";
import type { AcpAgentView, ProviderEntry } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { AddCard, Group, KState, LinkRow, Notice, TextButton, Tag } from "../controls";
import { AgentForm } from "../models/agent-form";
import { isCustomProvider } from "../models/defs";
import { ProviderForm, type ProviderSubmit } from "../models/provider-form";
import { SectionHead } from "../section-head";
import { selectSettingsSection } from "../store";
import { useConfigEdit } from "../use-config-edit";
import { AgentsGroup } from "./agents-group";

type Editing = { kind: "provider"; id: string } | { kind: "new-provider" } | { kind: "agent"; agent: AcpAgentView | null };

/**
 * 设置·模型（docs/web.md §15）：上面两个选择（默认、主对话），下面是提供商列表；
 * 点"编辑 / 添加"右侧整块换成提供商编辑视图（类型、密钥、自定义设置与整份模型目录，底部删除）。
 * 每次写都带读到的 `version`，成功写一句回执并刷新输入框下的模型菜单；出错显示服务端的原话。
 */
export function ModelsSection() {
  const query = useConfigModels();
  const queryClient = useQueryClient();
  const edit = useConfigEdit();
  const [editing, setEditing] = useState<Editing | null>(null);
  const [confirm, setConfirm] = useState(false);

  const config = query.data;
  if (query.isError) {
    return (
      <>
        <SectionHead title={m.settings_sec_models()} />
        <BlockError message={m.models_load_error({ message: errorText(query.error) })} onRetry={() => void query.refetch()} />
      </>
    );
  }
  if (!config) {
    return (
      <>
        <SectionHead title={m.settings_sec_models()} />
        <SkeletonRows count={6} />
      </>
    );
  }

  const completions = config.models;
  const busy = edit.busy !== "";
  const idle = () => {
    setEditing(null);
    setConfirm(false);
  };
  // 成功才收起表单；失败留着，原因写在表单（或确认框）下
  const send = async (key: string, run: Parameters<typeof edit.run>[1], done: string, note?: string) => {
    if (await edit.run(key, run, done, { note })) idle();
  };

  const submitProvider = ({ was, id, rename, body }: ProviderSubmit) =>
    send(
      "form",
      (version) => putProvider(id, version, body),
      rename ? m.models_done_provider_renamed({ from: was, to: rename }) : was ? m.models_done_provider_saved({ id }) : m.models_done_provider_added({ id }),
    );
  const formFailure = edit.failure?.key === "form" ? edit.failure.text : undefined;
  const confirmFailure = edit.failure?.key === "delete" ? edit.failure.text : undefined;
  const reread = () => {
    edit.setNotice(null);
    idle();
    void queryClient.invalidateQueries({ queryKey: configKeys.models });
    void queryClient.invalidateQueries({ queryKey: configKeys.settings });
    void queryClient.invalidateQueries({ queryKey: configKeys.env });
  };
  const notice = edit.notice && (
    <Notice bad={edit.notice.bad} className="mt-0 mb-3">
      <p>{edit.notice.text}</p>
      {edit.notice.reread && (
        <TextButton className="mt-1.5" onClick={reread}>
          {m.models_reread()}
        </TextButton>
      )}
    </Notice>
  );

  // ---- 编辑视图：整块换页 ----
  if (editing) {
    const back = (
      <TextButton quiet onClick={() => { edit.setFailure(null); idle(); }} className="mt-8 -mb-6 ml-5 inline-flex items-center gap-1 max-[600px]:mt-2 max-[600px]:mb-1 max-[600px]:ml-4">
        <Icon name="left" />
        {m.settings_sec_models()}
      </TextButton>
    );
    if (editing.kind === "agent") {
      const { agent } = editing;
      return (
        <>
          {back}
          <SectionHead title={agent ? agent.name : m.agents_add()} />
          <FormCard>
            <AgentForm agent={agent} onDone={idle} />
          </FormCard>
          {agent?.configured && <AgentDelete name={agent.name} onDone={idle} />}
        </>
      );
    }
    if (editing.kind === "new-provider") {
      return (
        <>
          {back}
          <SectionHead title={m.models_add_provider()} />
          {notice}
          <FormCard>
          <ProviderForm config={config} provider={null} busy={busy} failure={formFailure} onSubmit={(s) => void submitProvider(s)} onCancel={idle} />
          </FormCard>
        </>
      );
    }
    if (editing.kind === "provider") {
      const provider = config.providers.find((p) => p.id === editing.id);
      if (provider) {
        const count = completions.filter((model) => model.provider === provider.id).length;
        return (
          <>
            {back}
            <SectionHead title={provider.name || provider.id} description={provider.name ? provider.id : undefined} />
            {notice}
            <FormCard>
            <ProviderForm key={provider.id} config={config} provider={provider} busy={busy} failure={formFailure} onSubmit={(s) => void submitProvider(s)} onCancel={idle} />
            </FormCard>
            <DeleteArea
              open={confirm}
              onOpen={() => { edit.setFailure(null); setConfirm(true); }}
              text={count ? m.models_del_provider_used({ count }) : m.models_del_provider({ id: provider.id })}
              id={provider.id}
              busy={busy}
              failure={confirmFailure}
              onSure={() => void send("delete", (version) => deleteProvider(provider.id, version), m.models_done_provider_deleted({ id: provider.id }))}
              onCancel={() => setConfirm(false)}
            />
          </>
        );
      }
    }
    // 编辑的那一项已经不在了（别处删了）：落回下面的列表
  }

  // ---- 列表视图 ----
  const providerRow = (provider: ProviderEntry) => {
    const count = completions.filter((model) => model.provider === provider.id).length;
    const ready = provider.key_set || !!provider.auth;
    return (
      <Card
        key={provider.id}
        title={
          <>
            <span className="text-read">{provider.name || provider.id}</span>
            {isCustomProvider(provider.base_url) && <Tag className="ml-0">{m.models_tag_custom()}</Tag>}
          </>
        }
        desc={
          <>
            <KState tone={ready ? "ok" : "warn"}>{providerDotTitle(provider)}</KState>
            <span className="mx-1.5 text-faint">·</span>
            {m.models_model_count({ count })}
          </>
        }
        actions={
          <Button size="sm" onClick={() => { edit.setFailure(null); setConfirm(false); setEditing({ kind: "provider", id: provider.id }); }}>
            {ready ? m.models_edit() : m.models_fill_key()}
          </Button>
        }
      />
    );
  };

  return (
    <>
      <SectionHead title={m.settings_sec_models()} description={m.models_desc()} />
      {notice}
      {(config.providers.length > 0 || completions.some((model) => model.standalone)) && (
      <Group title={m.models_providers()}>
      {config.providers.map(providerRow)}
      {completions
        .filter((model) => model.standalone)
        .map((model) => (
          <Card
            key={`chat:${model.alias}`}
            title={
              <>
                <span className="text-read">{model.name || model.alias}</span>
                <Tag className="ml-0">{m.models_tag_custom()}</Tag>
              </>
            }
            actions={<span className="text-small text-muted">{m.models_standalone_only()}</span>}
          />
        ))}
      </Group>
      )}
      <AddCard
        onClick={() => {
          edit.setFailure(null);
          setConfirm(false);
          setEditing({ kind: "new-provider" });
        }}
      >
        <Icon name="plus" className="size-3.5" />
        {m.models_add_provider()}
      </AddCard>
      <AgentsGroup onEdit={(agent) => setEditing({ kind: "agent", agent })} />
      <div className="mt-8">
        <Group>
          <EnvRow />
        </Group>
      </div>
    </>
  );
}

function AgentDelete({ name, onDone }: { name: string; onDone: () => void }) {
  const remove = useDeleteAcpAgent();
  const [open, setOpen] = useState(false);
  return (
    <DeleteArea
      open={open}
      onOpen={() => setOpen(true)}
      text={m.agents_del()}
      id={name}
      busy={remove.isPending}
      failure={remove.isError ? errorText(remove.error) : undefined}
      onSure={() => remove.mutate(name, { onSuccess: onDone })}
      onCancel={() => setOpen(false)}
    />
  );
}

/** 保险库的入口：服务商的密钥在各自的「编辑」里填，那边是全部，连接要用的也在。 */
function EnvRow() {
  const env = useConfigEnv();
  const vars = env.data?.vars ?? [];
  const missing = vars.filter((v) => !v.set).length;
  const desc = env.isError ? errorText(env.error) : !env.data ? " " : missing ? m.about_env_count_missing({ count: vars.length, missing }) : m.about_env_count({ count: vars.length });
  return <LinkRow title={m.settings_sec_env()} desc={desc} onClick={() => selectSettingsSection("vault")} />;
}

function providerDotTitle(provider: ProviderEntry): string {
  if (provider.auth) return m.models_key_login({ auth: provider.auth });
  if (provider.key_set) return m.models_key_set({ name: provider.env_key ?? "" });
  return provider.env_key ? m.models_key_missing({ name: provider.env_key }) : m.models_key_unnamed();
}

/** 编辑视图的表单放在一张卡里。 */
const FormCard = ({ children }: { children: ReactNode }) => <div className="rounded-card bg-card px-5 pt-1 pb-5 shadow-ring max-[600px]:px-4">{children}</div>;

/** 提供商的一行，和其余设置行同一套尺寸：上一行名称与标签，下一行凭证状态与模型数，操作在右。 */
function Card({ title, desc, actions }: { title: ReactNode; desc?: ReactNode; actions?: ReactNode }) {
  return (
    <section className="border-b border-rule py-4 last:border-b-0 max-[600px]:py-3.5">
      <header className="flex items-center gap-6 max-[600px]:gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex min-h-5.5 flex-wrap items-center gap-x-2 gap-y-1 text-read leading-5.5">{title}</div>
          {desc && <p className="mt-1 text-label leading-5 text-muted">{desc}</p>}
        </div>
        {actions && <span className="flex shrink-0 items-center gap-3">{actions}</span>}
      </header>
    </section>
  );
}

/** 编辑视图底部的删除：先点一下展开确认，被引用的由 Gateway 拒绝，原话写在确认框里。 */
function DeleteArea({
  open,
  onOpen,
  text,
  id,
  busy,
  failure,
  onSure,
  onCancel,
}: {
  open: boolean;
  onOpen: () => void;
  text: string;
  id: string;
  busy: boolean;
  failure?: string;
  onSure: () => void;
  onCancel: () => void;
}) {
  return (
    <div className="mt-8 border-t border-rule pt-4">
      {open ? (
        <div className="rounded-control p-3 text-label shadow-[0_0_0_1px_var(--color-negative-ring)]">
          <p>{text}</p>
          {failure && <p className="mt-2 text-negative">{failure}</p>}
          <div className="mt-2.5 flex flex-wrap gap-2">
            <Button variant="danger" disabled={busy} onClick={onSure}>
              {m.models_del_sure({ id })}
            </Button>
            <Button onClick={onCancel}>{m.cancel()}</Button>
          </div>
        </div>
      ) : (
        <Button variant="danger" onClick={onOpen}>
          {m.models_delete()}
        </Button>
      )}
    </div>
  );
}

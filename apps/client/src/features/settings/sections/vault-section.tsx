import { deleteSecret, keys, putSecret, useBots, useVault } from "@komo/api";
import type { VaultPutRequest, VaultResponse, VaultSecret } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { formatList } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { Field, FormError, KState, SettingsCard, TextInput } from "../controls";
import { SecretInput } from "../secret-input";
import { SectionHead } from "../section-head";

/** 正在做的一件事：添加、改哪一条、确认删哪一条。 */
type Doing = { kind: "add" } | { kind: "edit" | "delete"; name: string } | null;

/** 保险库（docs/vault.md §6）：给 Bot 用的密钥，一行一个，只看得到名字和做什么用。 */
export function VaultSection() {
  const vault = useVault();
  const queryClient = useQueryClient();
  const [doing, setDoing] = useState<Doing>(null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");

  const start = (next: Doing) => {
    setDoing(next);
    setFailure("");
  };
  const write = async (action: () => Promise<VaultResponse>) => {
    if (busy) return;
    setBusy(true);
    setFailure("");
    try {
      queryClient.setQueryData(keys.vault, await action());
      setDoing(null);
    } catch (error) {
      setFailure(m.vault_failed({ message: errorText(error) }));
    }
    setBusy(false);
  };

  const head = <SectionHead title={m.settings_sec_vault()} description={m.vault_desc()} />;
  if (vault.isError && !vault.data) {
    return (
      <>
        {head}
        <BlockError message={m.vault_load_error({ message: errorText(vault.error) })} onRetry={() => void vault.refetch()} />
      </>
    );
  }
  if (!vault.data) {
    return (
      <>
        {head}
        <SkeletonRows count={3} />
      </>
    );
  }
  const secrets = vault.data.secrets;
  const form = (known?: VaultSecret) => (
    <SecretForm
      key={known?.name ?? ""}
      known={known}
      taken={secrets.map((secret) => secret.name)}
      busy={busy}
      failure={failure}
      onCancel={() => start(null)}
      onSave={(name, body) => void write(() => putSecret(name, body))}
    />
  );
  return (
    <>
      {head}
      {secrets.length > 0 && (
        <div className="overflow-hidden rounded-card bg-card px-5 shadow-ring max-[600px]:px-4">
          {secrets.map((secret) => (
            <SettingsCard key={secret.name}>
              {doing?.kind === "edit" && doing.name === secret.name ? (
                form(secret)
              ) : (
                <SecretRow secret={secret} onEdit={() => start({ kind: "edit", name: secret.name })} onDelete={() => start({ kind: "delete", name: secret.name })} />
              )}
              {doing?.kind === "delete" && doing.name === secret.name && (
                <div className="mt-3">
                  <p className="m-0 text-label leading-5">{m.vault_delete_ask()}</p>
                  <div className="mt-2.5 flex gap-2">
                    <Button variant="danger" size="sm" disabled={busy} onClick={() => void write(() => deleteSecret(secret.name))}>
                      {m.vault_delete()}
                    </Button>
                    <Button size="sm" onClick={() => start(null)}>
                      {m.cancel()}
                    </Button>
                  </div>
                  {failure && <FormError>{failure}</FormError>}
                </div>
              )}
            </SettingsCard>
          ))}
        </div>
      )}
      {secrets.length === 0 && doing?.kind !== "add" && (
        <div className="rounded-card bg-card px-5 py-10 text-center shadow-ring">
          <p className="m-0 text-read">{m.vault_empty()}</p>
          <p className="mt-1.5 mb-0 text-label leading-5 text-muted">{m.vault_empty_hint()}</p>
        </div>
      )}
      {doing?.kind === "add" ? (
        <div className={cn("rounded-card bg-card p-5 shadow-ring max-[600px]:p-4", secrets.length > 0 && "mt-4")}>{form()}</div>
      ) : (
        <div className={cn("mt-4 flex", secrets.length === 0 && "justify-center")}>
          <Button onClick={() => start({ kind: "add" })}>
            <Icon name="plus" />
            {m.vault_add()}
          </Button>
        </div>
      )}
    </>
  );
}

function SecretRow({ secret, onEdit, onDelete }: { secret: VaultSecret; onEdit: () => void; onDelete: () => void }) {
  const bots = useBots().data?.bots ?? [];
  const only = bots.filter((bot) => secret.bots.includes(bot.id)).map((bot) => bot.name);
  // 等菜单收完焦点再换成表单，免得刚聚焦的输入框又被菜单抢走焦点
  const after = (action: () => void) => () => window.setTimeout(action, 0);
  return (
    <div className="flex items-center gap-3">
      <div className="min-w-0 flex-1">
        <h4 className="m-0 font-mono text-label leading-5.5 font-medium [overflow-wrap:anywhere]">{secret.name}</h4>
        {secret.note && <p className="mt-0.5 mb-0 text-label leading-5 text-muted [overflow-wrap:anywhere]">{secret.note}</p>}
        {secret.bots.length > 0 && <p className="mt-0.5 mb-0 text-small text-faint">{only.length ? m.vault_only({ names: formatList(only) }) : m.vault_only_gone()}</p>}
        {secret.sealed && (
          <p className="mt-1 mb-0">
            <KState tone="warn">{m.vault_sealed()}</KState>
          </p>
        )}
      </div>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" label={m.vault_more({ name: secret.name })} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" size="compact">
          <DropdownMenuItem size="compact" className="narrow:h-11" onSelect={after(onEdit)}>
            {m.vault_edit()}
          </DropdownMenuItem>
          <DropdownMenuItem size="compact" danger className="narrow:h-11" onSelect={after(onDelete)}>
            {m.vault_delete()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

/** 添加和修改同一张表。修改时名字不动，密钥留空就是不换。 */
function SecretForm({
  known,
  taken,
  busy,
  failure,
  onCancel,
  onSave,
}: {
  known?: VaultSecret;
  taken: string[];
  busy: boolean;
  failure: string;
  onCancel: () => void;
  onSave: (name: string, body: VaultPutRequest) => void;
}) {
  const bots = useBots().data?.bots ?? [];
  const [name, setName] = useState(known?.name ?? "");
  const [value, setValue] = useState("");
  const [note, setNote] = useState(known?.note ?? "");
  // 不能用它的那几个 bot：默认谁都能用，以后新建的也能
  const [barred, setBarred] = useState<string[] | null>(null);
  const off = barred ?? (known?.bots.length ? bots.filter((bot) => !known.bots.includes(bot.id)).map((bot) => bot.id) : []);
  const allowed = bots.filter((bot) => !off.includes(bot.id)).map((bot) => bot.id);
  const duplicate = !known && taken.includes(name.trim());
  const nobody = bots.length > 0 && allowed.length === 0;
  const ready = name.trim() !== "" && (value.trim() !== "" || (known && !known.sealed)) && !duplicate && !nobody;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!ready || busy) return;
    const body: VaultPutRequest = { note: note.trim() };
    if (value.trim()) body.value = value;
    if (barred) body.bots = off.length ? allowed : [];
    onSave(name.trim(), body);
  };
  return (
    <form onSubmit={submit} className="flex flex-col gap-4" autoComplete="off">
      {known ? (
        <h4 className="m-0 font-mono text-label font-medium [overflow-wrap:anywhere]">{known.name}</h4>
      ) : (
        <Field label={m.vault_name()} htmlFor="vault-name" hint={duplicate ? <span className="text-negative">{m.vault_name_taken()}</span> : undefined}>
          <TextInput
            id="vault-name"
            mono
            autoFocus
            autoComplete="off"
            autoCapitalize="characters"
            spellCheck={false}
            maxLength={64}
            placeholder="GITHUB_TOKEN"
            value={name}
            // 空格和横线不能当变量名，边打边换成下划线
            onChange={(event) => setName(event.target.value.replace(/[\s-]/g, "_"))}
          />
        </Field>
      )}
      <Field label={m.vault_value()} htmlFor="vault-value">
        <SecretInput id="vault-value" autoFocus={!!known} value={value} onChange={setValue} {...(known && !known.sealed ? { placeholder: m.vault_value_keep() } : {})} />
      </Field>
      <Field label={m.vault_note()} htmlFor="vault-note">
        <TextInput id="vault-note" maxLength={200} placeholder={m.vault_note_hint()} value={note} onChange={(event) => setNote(event.target.value)} />
      </Field>
      {bots.length > 1 && (
        <fieldset className="m-0 min-w-0 border-0 p-0">
          <legend className="mb-1.5 p-0 text-label font-medium">{m.vault_bots()}</legend>
          <div className="flex flex-wrap gap-x-5 gap-y-1.5">
            {bots.map((bot) => (
              <label key={bot.id} className="flex cursor-pointer items-center gap-2 text-label narrow:min-h-11">
                <input
                  type="checkbox"
                  className="size-4 accent-(--color-primary)"
                  checked={!off.includes(bot.id)}
                  onChange={(event) => setBarred(event.target.checked ? off.filter((id) => id !== bot.id) : [...off, bot.id])}
                />
                {bot.name}
              </label>
            ))}
          </div>
          {nobody && <p className="mt-1.5 mb-0 text-small text-negative">{m.vault_bots_none()}</p>}
        </fieldset>
      )}
      {failure && <FormError className="mt-0">{failure}</FormError>}
      <div className="flex justify-end gap-2">
        <Button onClick={onCancel}>{m.cancel()}</Button>
        <Button variant="primary" type="submit" disabled={busy || !ready}>
          {busy ? m.controls_saving() : m.controls_save()}
        </Button>
      </div>
    </form>
  );
}

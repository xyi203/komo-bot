import { keys, putSecret, SECRET_DECLINED, SECRET_SAVED } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Button } from "@/components/ui/button";
import { SecretInput } from "@/features/settings/secret-input";
import { m } from "@/paraglide/messages.js";
import { serverText } from "./model";
import { FormError } from "./parts";

/**
 * Bot 要密钥时问题下面的一格（docs/vault.md §5）：填的直接存进保险库，答复里只有「存好了」或「先不给」。
 * 已经存进去、答复没发出去的，再点一次就行。
 */
export function SecretForm({ name, busy, onAnswer }: { name: string; busy: boolean; onAnswer: (answer: string) => Promise<void> }) {
  const queryClient = useQueryClient();
  const [value, setValue] = useState("");
  const [saving, setSaving] = useState(false);
  const [fail, setFail] = useState("");
  const locked = busy || saving;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (locked || !value.trim()) return;
    setSaving(true);
    setFail("");
    try {
      queryClient.setQueryData(keys.vault, await putSecret(name, { value }));
      await onAnswer(SECRET_SAVED);
    } catch (error) {
      setFail(m.vault_failed({ message: serverText(error) }));
    }
    setSaving(false);
  };
  return (
    <form onSubmit={(event) => void submit(event)} className="mt-2.5 flex flex-col gap-2.5" autoComplete="off">
      <label className="flex flex-col gap-1.5">
        <span className="font-mono text-label text-muted [overflow-wrap:anywhere]">{name}</span>
        <SecretInput value={value} onChange={setValue} disabled={locked} />
      </label>
      <p className="m-0 text-small leading-4.5 text-muted">{m.vault_card_hint()}</p>
      <div className="flex justify-end gap-2">
        <Button className="narrow:h-11" disabled={locked} onClick={() => void onAnswer(SECRET_DECLINED)}>
          {m.vault_card_decline()}
        </Button>
        <Button className="narrow:h-11" variant="primary" type="submit" disabled={locked || !value.trim()}>
          {m.vault_card_save()}
        </Button>
      </div>
      {fail && (
        <div role="alert">
          <FormError>{fail}</FormError>
        </div>
      )}
    </form>
  );
}

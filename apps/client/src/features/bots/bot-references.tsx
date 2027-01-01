import { deleteBotReference, putBotReference, useBotReferences } from "@komo/api";
import { useQueryClient } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { serverText } from "@/features/items/model";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { DeskAction, DeskGroup, DeskIcon, deskNone, DeskRemove, DeskRow } from "./desktop-parts";
import { formatSize } from "./library";

/** Gateway 一份最多收这么大（`bot_files::own::REFERENCE_LIMIT`）。 */
const LIMIT = 20 * 1024 * 1024;

/** 参考资料：传给这个 bot 的文件。它先看到文件名，用到时自己读；同名的换成新的。 */
export function References({ id }: { id: string }) {
  const queryClient = useQueryClient();
  const input = useRef<HTMLInputElement>(null);
  const references = useBotReferences(id);
  const [busy, setBusy] = useState(false);
  const [failures, setFailures] = useState<string[]>([]);
  const files = references.data?.files ?? [];
  const upload = async (chosen: readonly File[]) => {
    setBusy(true);
    const failed: string[] = [];
    for (const file of chosen) {
      if (file.size > LIMIT) {
        failed.push(m.bot_refs_too_big({ name: file.name }));
        continue;
      }
      try {
        await putBotReference(queryClient, id, file);
      } catch (error) {
        failed.push(m.bot_refs_failed({ name: file.name, message: serverText(error) }));
      }
    }
    setFailures(failed);
    setBusy(false);
  };
  const remove = async (name: string) => {
    setBusy(true);
    setFailures([]);
    try {
      await deleteBotReference(queryClient, id, name);
    } catch (error) {
      setFailures([m.bots_save_error({ message: serverText(error) })]);
    }
    setBusy(false);
  };
  return (
    <DeskGroup
      title={m.bot_refs()}
      action={
        references.data && (
          <DeskAction disabled={busy} onClick={() => input.current?.click()}>
            {m.bot_refs_upload()}
          </DeskAction>
        )
      }
    >
      <input
        ref={input}
        type="file"
        multiple
        hidden
        aria-label={m.bot_refs_upload()}
        onChange={(event) => {
          void upload([...(event.target.files ?? [])]);
          event.target.value = "";
        }}
      />
      {files.map((file) => (
        <DeskRow key={file.name} icon={<DeskIcon name="file" />} title={file.name} desc={formatSize(file.size)}>
          <DeskRemove label={m.bot_app_actions({ name: file.name })} action={m.bot_skill_delete()} confirm={m.bots_delete_confirm()} disabled={busy} onRemove={() => void remove(file.name)} />
        </DeskRow>
      ))}
      {!files.length && <p className={deskNone}>{references.isError ? errorText(references.error) : references.data ? m.bot_refs_none() : m.sessions_loading()}</p>}
      {failures.length > 0 && (
        <div role="alert" className="border-t border-rule py-2.5 text-label text-negative">
          {failures.map((line) => (
            <p key={line} className="m-0">
              {line}
            </p>
          ))}
        </div>
      )}
    </DeskGroup>
  );
}

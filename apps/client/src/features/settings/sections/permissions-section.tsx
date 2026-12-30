import { configKeys, deletePermission, keys, usePermissions } from "@komo/api";
import type { PermissionKind } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { BlockError, SkeletonRows } from "@/components/page";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, LinkRow, Panel, Pill, SettingsCard } from "../controls";
import { SectionHead } from "../section-head";
import { selectSettingsSection } from "../store";

const KINDS: Record<PermissionKind, () => string> = { command: m.perm_kind_command, app: m.perm_kind_app, mail: m.perm_kind_mail };

// 和 docs/confirm.md §1 的表一一对应，规则在后端 `card/shell.rs`；`always` 的不能「以后都允许」
const ASKS: { title: () => string; desc: () => string; always?: boolean }[] = [
  { title: m.ask_push, desc: m.ask_push_desc },
  { title: m.ask_upload, desc: m.ask_upload_desc },
  { title: m.ask_remote, desc: m.ask_remote_desc },
  { title: m.ask_service, desc: m.ask_service_desc },
  { title: m.ask_delete, desc: m.ask_delete_desc, always: true },
  { title: m.ask_admin, desc: m.ask_admin_desc, always: true },
  { title: m.ask_mail, desc: m.ask_mail_desc },
];

/** 权限：Bot 要先问的事（定好的，改不了），和不用问的（卡片里选过「以后都允许」、应用里设成「直接做」的，只能删）。 */
export function PermissionsSection() {
  return (
    <>
      <SectionHead title={m.settings_sec_permissions()} />
      <Group title={m.ask_title()} hint={m.ask_hint()}>
        {ASKS.map((ask) => (
          <SettingsCard key={ask.title()}>
            <CardRow inline title={ask.title()} desc={ask.desc()} control={ask.always && <Pill>{m.ask_always()}</Pill>} />
          </SettingsCard>
        ))}
        <LinkRow title={m.ask_apps()} desc={m.ask_apps_desc()} onClick={() => selectSettingsSection("connect")} />
      </Group>
      <Group title={m.perm_title()}>
        <Rules />
      </Group>
    </>
  );
}

function Rules() {
  const permissions = usePermissions();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState("");
  const [failure, setFailure] = useState("");
  const remove = async (id: string) => {
    setBusy(id);
    setFailure("");
    try {
      queryClient.setQueryData(keys.permissions, await deletePermission(id));
      await queryClient.invalidateQueries({ queryKey: configKeys.mcp });
    } catch (error) {
      setFailure(m.perm_delete_error({ message: errorText(error) }));
    }
    setBusy("");
  };
  if (permissions.isError) return <BlockError message={m.perm_load_error({ message: errorText(permissions.error) })} onRetry={() => void permissions.refetch()} />;
  if (!permissions.data) return <SkeletonRows count={2} />;
  if (!permissions.data.rules.length) {
    return (
      <Panel className="py-4">
        <p className="m-0 text-label text-muted">{m.perm_empty()}</p>
      </Panel>
    );
  }
  return (
    <>
      {permissions.data.rules.map((rule) => (
        <SettingsCard key={rule.id} className="flex items-center gap-3">
          <span className="min-w-0 flex-1 text-read leading-5.5 [overflow-wrap:anywhere]">{rule.label}</span>
          <span className="shrink-0 text-small text-muted">{KINDS[rule.kind]()}</span>
          <IconButton name="trash" label={m.perm_delete({ label: rule.label })} disabled={busy !== ""} onClick={() => void remove(rule.id)} />
        </SettingsCard>
      ))}
      {failure && <FormError className="mb-2.5">{failure}</FormError>}
    </>
  );
}

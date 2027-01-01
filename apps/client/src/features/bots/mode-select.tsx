import type { BotDetail } from "@komo/protocol";
import { CardRow, Group, NativeSelect, SettingsCard } from "@/features/settings/controls";
import { m } from "@/paraglide/messages.js";
import { useSaveBot } from "./use-save-bot";

/** 权限（`docs/confirm.md` §1.1），电脑上资料页和设置页都是一行一个下拉。`bot.toml` 里别的沙箱档位都算自动。 */
export function ModeSelect({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const readOnly = detail.sandbox === "read-only";
  return (
    <Group title={m.bot_mode()} hint={readOnly ? m.bot_mode_read_desc() : m.bot_mode_auto_desc()}>
      <SettingsCard className="py-2.5">
        <CardRow
          inline
          title={<label htmlFor="bot-mode">{m.bot_mode_approvals()}</label>}
          control={
            <NativeSelect id="bot-mode" value={readOnly ? "read-only" : "full"} disabled={busy} onChange={(event) => void save({ sandbox: event.target.value })} className="min-w-24">
              <option value="full">{m.bot_mode_auto()}</option>
              <option value="read-only">{m.bot_mode_read()}</option>
            </NativeSelect>
          }
        />
      </SettingsCard>
    </Group>
  );
}

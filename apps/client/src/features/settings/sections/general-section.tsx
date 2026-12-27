import { putSetting, useConfigSettings } from "@komo/api";
import type { ConfigSetting } from "@komo/protocol";
import { useState, type ReactNode } from "react";
import { BlockError } from "@/components/page";
import { errorText } from "@/lib/errors";
import { useLocale } from "@/lib/i18n";
import { THEMES, useTheme, type Theme } from "@/lib/theme";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, NativeSelect, SettingsCard, TextButton, TextInput } from "../controls";
import { SectionHead } from "../section-head";
import { useConfigEdit } from "../use-config-edit";
import { AccountRow, DevicesRow } from "./account-section";
import { PushRow } from "./push-row";
import { TailscaleGroup } from "./tailscale-group";

const NAMES = { "zh-CN": () => m.language_zh_cn(), en: () => m.language_en() } as const;

const THEME_NAMES: Record<Theme, () => string> = { dark: m.theme_dark, light: m.theme_light, system: m.theme_system };

/** 通用：外观与语言、通知（都只管这台设备），用手机访问，时区，账号与登录过的设备。 */
export function GeneralSection() {
  return (
    <>
      <SectionHead title={m.settings_sec_general()} />
      <GeneralGroups />
      <Group title={m.account_title()}>
        <AccountRow />
        <DevicesRow />
      </Group>
    </>
  );
}

/** 手机上的设置首页：账号，几个大类的入口（`children`），再是通用里的几组。 */
export function PhoneHome({ children }: { children: ReactNode }) {
  return (
    <>
      <Group>
        <AccountRow />
      </Group>
      <Group>{children}</Group>
      <GeneralGroups />
      <Group>
        <DevicesRow />
      </Group>
    </>
  );
}

function GeneralGroups() {
  const { locale, locales, select } = useLocale();
  const [theme, selectTheme] = useTheme();
  const settings = useConfigSettings();
  const edit = useConfigEdit();
  const timezone = settings.data?.settings.find((setting) => setting.key === TIMEZONE_KEY);
  return (
    <>
      <Group title={m.settings_group_look()}>
        <SettingsCard>
          <CardRow inline title={<label htmlFor="set-theme">{m.theme_name()}</label>} control={<Pick id="set-theme" value={theme} options={THEMES.map((value) => ({ value, label: THEME_NAMES[value]() }))} onChange={selectTheme} />} />
        </SettingsCard>
        <SettingsCard>
          <CardRow inline title={<label htmlFor="set-language">{m.language_label()}</label>} control={<Pick id="set-language" value={locale} options={locales.map((code) => ({ value: code, label: NAMES[code]() }))} onChange={select} />} />
        </SettingsCard>
      </Group>
      <Group title={m.push_title()}>
        <PushRow />
      </Group>
      <TailscaleGroup />
      {(timezone || settings.isError) && (
        <Group title={m.settings_group_time()}>
          {settings.isError ? (
            <BlockError message={m.config_load_error({ message: errorText(settings.error) })} onRetry={() => void settings.refetch()} />
          ) : (
            <TimezoneRow setting={timezone} edit={edit} />
          )}
        </Group>
      )}
    </>
  );
}

/** 靠右的窄下拉：选项短，一改就生效。 */
function Pick<T extends string>({ id, value, options, onChange }: { id: string; value: T; options: { value: T; label: string }[]; onChange: (next: T) => void }) {
  return (
    <NativeSelect id={id} value={value} onChange={(event) => onChange(event.target.value as T)} className="min-w-32 max-[600px]:min-w-0 max-[600px]:border-0 max-[600px]:bg-transparent max-[600px]:pr-0 max-[600px]:text-right max-[600px]:text-muted max-[600px]:shadow-none">
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </NativeSelect>
  );
}

const TIMEZONE_KEY = "owner.timezone";

/**
 * 用户时区（config.toml 的 `[owner] timezone`）：主动看看的时刻、整理的「今天」、新建定时不给时区时都按它。
 * 没写时生效值是系统时区；选项是 IANA 名，输入框带补全，回车或点保存才写。
 */
function TimezoneRow({ setting, edit }: { setting: ConfigSetting | undefined; edit: ReturnType<typeof useConfigEdit> }) {
  const current = typeof setting?.effective === "string" ? setting.effective : "";
  const [draft, setDraft] = useState<string | null>(null);
  if (!setting) return null;
  const written = typeof setting.value === "string" ? setting.value : null;
  const value = draft ?? current;
  const label = m.owner_timezone_title();
  const save = (next: string | null) =>
    void edit.run(TIMEZONE_KEY, (version) => putSetting(TIMEZONE_KEY, version, next), m.config_done_set({ label })).then(() => setDraft(null));
  const dirty = draft !== null && draft.trim() !== "" && draft.trim() !== current;
  return (
    <SettingsCard>
      <CardRow
        title={<label htmlFor="owner-timezone">{label}</label>}
        desc={written ? m.owner_timezone_desc() : m.owner_timezone_desc_system({ zone: current })}
        control={
          <form
            className="flex items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (dirty) save((draft ?? "").trim());
            }}
          >
            <TextInput id="owner-timezone" mono list="owner-timezone-options" value={value} onChange={(e) => setDraft(e.target.value)} className="w-56" />
            <datalist id="owner-timezone-options">
              {(setting.options ?? []).map((zone) => (
                <option key={zone} value={zone} />
              ))}
            </datalist>
            {dirty && (
              <TextButton type="submit" disabled={edit.busy !== ""}>
                {m.owner_timezone_save()}
              </TextButton>
            )}
            {written && !dirty && (
              <TextButton type="button" quiet disabled={edit.busy !== ""} onClick={() => save(null)}>
                {m.owner_timezone_follow_system()}
              </TextButton>
            )}
          </form>
        }
      />
      {edit.failure?.key === TIMEZONE_KEY && <FormError>{edit.failure.text}</FormError>}
    </SettingsCard>
  );
}

import { putSetting, useConfigSettings, useGatewayHealth } from "@komo/api";
import type { ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { useLocale } from "@/lib/i18n";
import { THEMES, useTheme, type Theme } from "@/lib/theme";
import { sameClock } from "@/lib/timezone";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, LinkRow, NativeSelect, SettingsCard } from "../controls";
import { SectionHead } from "../section-head";
import { selectSettingsSection } from "../store";
import { useConfigEdit } from "../use-config-edit";
import { AccountRow, DevicesRow } from "./account-section";
import { DesktopConnectionRow, desktopConnection } from "./desktop-connection";
import { ProblemGroup } from "./problem-group";
import { PushRow } from "./push-row";
import { TailscaleGroup } from "./tailscale-group";

const NAMES = { "zh-CN": () => m.language_zh_cn(), en: () => m.language_en() } as const;

const THEME_NAMES: Record<Theme, () => string> = { dark: m.theme_dark, light: m.theme_light, system: m.theme_system };

/** 通用：要处理的（平时没有）、外观、通知与手机、共享记忆、账号。外观和通知只管这台设备。 */
export function GeneralSection() {
  return (
    <>
      <SectionHead title={m.settings_sec_general()} />
      <ProblemGroup />
      <GeneralGroups />
      <Group title={m.account_title()}>
        <AccountRow />
        <DevicesRow />
        <ServerRows />
      </Group>
    </>
  );
}

/** 手机上的设置首页：账号，要处理的，另外几类的入口（`children`），再是通用里的几组。 */
export function PhoneHome({ children }: { children: ReactNode }) {
  return (
    <>
      <Group>
        <AccountRow />
      </Group>
      <ProblemGroup />
      <Group>{children}</Group>
      <GeneralGroups />
      <Group>
        <DevicesRow />
        <ServerRows />
      </Group>
    </>
  );
}

function GeneralGroups() {
  const { locale, locales, select } = useLocale();
  const [theme, selectTheme] = useTheme();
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
      <Group title={m.settings_group_bots()}>
        <PushRow />
        <TimezoneRow />
        <LinkRow title={m.settings_sec_memory()} desc={m.mem_shared_hint()} onClick={() => selectSettingsSection("memory")} />
      </Group>
      <TailscaleGroup />
    </>
  );
}

/** 版本；桌面壳里还有连着哪一台，去壳的连接设置改。连不上时外壳自己会说，这里不再写状态。 */
function ServerRows() {
  const health = useGatewayHealth().data;
  const desktop = desktopConnection();
  return (
    <>
      {desktop && <DesktopConnectionRow api={desktop} />}
      {health && (
        <SettingsCard>
          <CardRow inline title={m.gateway_version()} control={<span className="text-muted tabular-nums">{health.version}</span>} />
        </SettingsCard>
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
 * 用户时区（config.toml 的 `[owner] timezone`，没写时跟系统）：主动看看、每日整理和新建定时都按它。
 * 平时不用管，只有和这台设备的时区不一样（Komo 装在容器里常是 UTC，或者人出了远门）才画这一行，一个按钮改成这台设备的。
 */
function TimezoneRow() {
  const setting = useConfigSettings().data?.settings.find((row) => row.key === TIMEZONE_KEY);
  const edit = useConfigEdit();
  const here = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const current = typeof setting?.effective === "string" ? setting.effective : "";
  if (!current || !here || sameClock(current, here)) return null;
  const label = m.owner_timezone_title();
  return (
    <SettingsCard>
      <CardRow
        title={label}
        desc={m.owner_timezone_mismatch({ zone: current, here })}
        control={
          <Button size="sm" disabled={edit.busy !== ""} onClick={() => void edit.run(TIMEZONE_KEY, (version) => putSetting(TIMEZONE_KEY, version, here), m.config_done_set({ label }))}>
            {m.owner_timezone_use({ here })}
          </Button>
        }
      />
      {edit.failure?.key === TIMEZONE_KEY && <FormError>{edit.failure.text}</FormError>}
    </SettingsCard>
  );
}

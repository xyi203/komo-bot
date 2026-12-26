import { putSetting, useConfigSettings, useMemoryStatus } from "@komo/api";
import type { ConfigSetting } from "@komo/protocol";
import { useState } from "react";
import { BlockError, SkeletonRows } from "@/components/page";
import { errorText } from "@/lib/errors";
import { formatNumber } from "@/lib/format";
import { useLocale } from "@/lib/i18n";
import { THEMES, useTheme, type Theme } from "@/lib/theme";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Segmented, SettingsCard, Switch, TextButton, TextInput } from "../controls";
import { EditNoticeView } from "../rich";
import { SectionHead } from "../section-head";
import { useConfigEdit } from "../use-config-edit";
import { PushRow } from "./push-row";

const NAMES = { "zh-CN": () => m.language_zh_cn(), en: () => m.language_en() } as const;

const THEME_NAMES: Record<Theme, () => string> = { dark: m.theme_dark, light: m.theme_light, system: m.theme_system };

// 通用里的开关：键由 Gateway 给（GET /v1/config/settings），名字与说明是界面自己的文字
const TOGGLES = [
  { key: "compaction.enabled", label: () => m.config_compaction(), desc: () => m.config_compaction_desc() },
] as const;

/**
 * 通用：语言与外观（只存在这台设备）、自动压缩开关（一改就写）、记忆服务的连接状态（只读）。
 * 工具结果上限、各种时限不在界面里（原型已精简，仍可在配置文件里改）。
 */
export function GeneralSection() {
  const { locale, locales, select } = useLocale();
  const [theme, selectTheme] = useTheme();
  const settings = useConfigSettings();
  const edit = useConfigEdit();

  return (
    <>
      <SectionHead title={m.settings_sec_general()} />
      <SettingsCard>
        <CardRow
          title={m.language_label()}
          desc={m.general_language_desc()}
          control={<Segmented label={m.language_label()} value={locale} onChange={select} options={locales.map((code) => ({ value: code, label: NAMES[code]() }))} />}
        />
      </SettingsCard>
      <SettingsCard>
        <CardRow
          title={m.theme_label()}
          desc={m.theme_desc()}
          control={<Segmented label={m.theme_label()} value={theme} onChange={selectTheme} options={THEMES.map((value) => ({ value, label: THEME_NAMES[value]() }))} />}
        />
      </SettingsCard>
      <PushRow />
      <EditNoticeView notice={edit.notice} />
      {settings.isError ? (
        <BlockError message={m.config_load_error({ message: errorText(settings.error) })} onRetry={() => void settings.refetch()} />
      ) : !settings.data ? (
        <SkeletonRows count={2} className="h-16" />
      ) : (
        TOGGLES.map(({ key, label, desc }) => {
          const setting = settings.data.settings.find((x) => x.key === key);
          if (!setting) return null;
          return (
            <SettingsCard key={key}>
              <CardRow
                inline
                title={label()}
                desc={desc()}
                control={
                  <Switch
                    checked={setting.effective === true}
                    label={label()}
                    disabled={edit.busy !== ""}
                    onChange={(next) => void edit.run(key, (version) => putSetting(key, version, next), m.config_done_set({ label: label() }))}
                  />
                }
              />
              {edit.failure?.key === key && <FormError>{edit.failure.text}</FormError>}
            </SettingsCard>
          );
        })
      )}
      {settings.data && <TimezoneRow setting={settings.data.settings.find((x) => x.key === TIMEZONE_KEY)} edit={edit} />}
      <MemoryServiceRow />
    </>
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

/** 记忆服务（Hindsight）的连接状态：地址只读（来自 config.toml），连得上与否、存了多少条。 */
function MemoryServiceRow() {
  const status = useMemoryStatus();
  const first = status.data;
  const desc = status.isError ? (
    <span className="text-negative">{m.memory_service_error({ message: errorText(status.error) })}</span>
  ) : !first ? (
    " "
  ) : !first.provider ? (
    <span className="text-pill-wait-ink">{m.memory_service_none()}</span>
  ) : first.error ? (
    <span className="text-negative">{m.memory_service_down({ url: first.url ?? "", message: first.error })}</span>
  ) : (
    m.memory_service_ok({ url: first.url ?? "", total: formatNumber(Number(first.total)) })
  );
  return (
    <SettingsCard>
      <CardRow
        title={m.memory_service_title()}
        desc={desc}
        control={
          (status.isError || first?.error) && <TextButton onClick={() => void status.refetch()}>{m.retry()}</TextButton>
        }
      />
    </SettingsCard>
  );
}

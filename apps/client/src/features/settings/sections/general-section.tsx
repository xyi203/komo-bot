import { putSetting, useConfigSettings, useMemoryStatus } from "@komo/api";
import { BlockError, SkeletonRows } from "@/components/page";
import { errorText } from "@/lib/errors";
import { formatNumber } from "@/lib/format";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Segmented, SettingsCard, Switch, TextButton } from "../controls";
import { EditNoticeView } from "../rich";
import { SectionHead } from "../section-head";
import { useConfigEdit } from "../use-config-edit";
import { PushRow } from "./push-row";

const NAMES = { "zh-CN": () => m.language_zh_cn(), en: () => m.language_en() } as const;

// 通用里的开关：键由 Gateway 给（GET /v1/config/settings），名字与说明是界面自己的文字
const TOGGLES = [
  { key: "compaction.enabled", label: () => m.config_compaction(), desc: () => m.config_compaction_desc() },
] as const;

/**
 * 通用：语言（只存在这台设备）、自动压缩开关（一改就写）、记忆服务的连接状态（只读）。
 * 工具结果上限、各种时限不在界面里（原型已精简，仍可在配置文件里改）。
 */
export function GeneralSection() {
  const { locale, locales, select } = useLocale();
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
      <MemoryServiceRow />
    </>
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
    m.memory_service_none()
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

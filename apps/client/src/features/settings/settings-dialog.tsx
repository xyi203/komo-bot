import { actionableIssues, useConfigCheck, useConfigModels, useMcp, useVault } from "@komo/api";
import type { ReactNode } from "react";
import { Icon, type IconName } from "@/components/icon";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { usePhone } from "@/lib/hooks";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { appName } from "./app-tools";
import { TextButton } from "./controls";
import { AppPage } from "./sections/app-page";
import { ConnectSection } from "./sections/connect-section";
import { GeneralSection, PhoneHome } from "./sections/general-section";
import { ModelsSection } from "./sections/models-section";
import { PermissionsSection } from "./sections/permissions-section";
import { VaultSection } from "./sections/vault-section";
import { closeSettings, SETTINGS_SECTIONS, selectSettingsSection, useSettingsState, type SettingsSection } from "./store";

const ICONS: Record<SettingsSection, IconName> = {
  general: "gear",
  models: "model",
  connect: "plug",
  permissions: "shield",
  vault: "vault",
};

const LABELS: Record<SettingsSection, () => string> = {
  general: () => m.settings_sec_general(),
  models: () => m.settings_sec_models(),
  connect: () => m.settings_sec_connect(),
  permissions: () => m.settings_sec_permissions(),
  vault: () => m.settings_sec_vault(),
};

const BODIES: Record<SettingsSection, () => ReactNode> = {
  general: () => <GeneralSection />,
  models: () => <ModelsSection />,
  connect: () => <ConnectSection />,
  permissions: () => <PermissionsSection />,
  vault: () => <VaultSection />,
};

/**
 * 设置（docs/web.md §15）：居中的弹窗，左边几类，右边大标题和一组一组的卡片，一行一项。
 * 只放要人定的：能自己定的不给开关，出了问题才在「通用」最上面写一行（`problem-group.tsx`）。单个 bot 的设置不在这里，从它的资料页进。
 * 弹窗关着时不挂载内容，所以每次打开都重读、没提交的表单随关闭丢掉。手机上从底部升起，先是一张列表（账号、几个大类的入口、通用的几项），点进去一类一屏，左上角返回。
 */
export function SettingsDialog() {
  const { open, section, app } = useSettingsState();
  const phone = usePhone();
  const home = phone && section === "general";
  return (
    <Dialog open={open} onOpenChange={(next) => !next && closeSettings()}>
      {open && (
        <DialogContent
          aria-describedby={undefined}
          // 打开时焦点落在弹窗本身，不给关闭按钮画焦点圈
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            (event.currentTarget as HTMLElement).focus();
          }}
          className="grid h-[min(720px,calc(100dvh-48px))] w-[min(940px,calc(100vw-48px))] grid-cols-[224px_minmax(0,1fr)] bg-surface max-[900px]:grid-cols-[176px_minmax(0,1fr)] max-[600px]:top-auto max-[600px]:bottom-0 max-[600px]:left-0 max-[600px]:h-[calc(100dvh-max(0.75rem,env(safe-area-inset-top)))] max-[600px]:w-screen max-[600px]:translate-none max-[600px]:grid-cols-1 max-[600px]:grid-rows-[auto_minmax(0,1fr)] max-[600px]:rounded-b-none max-[600px]:data-[state=open]:animate-[sheet-up_280ms_var(--ease-out-expo)]"
        >
          <DialogTitle className="sr-only">{m.settings_title()}</DialogTitle>
          <DialogDescription className="sr-only">{m.settings_title()}</DialogDescription>
          {phone ? (
            <header className="grid h-17 grid-cols-[2.75rem_minmax(0,1fr)_2.75rem] items-center px-4">
              {home ? (
                <IconButton name="x" label={m.settings_close()} onClick={closeSettings} className={sheetButton} />
              ) : (
                <IconButton name="left" label={m.settings_back()} onClick={() => selectSettingsSection(app ? section : "general")} className={sheetButton} />
              )}
              <span aria-hidden="true" className="truncate text-center text-body font-semibold">{home ? m.settings_title() : app ? appName(app) : LABELS[section]()}</span>
            </header>
          ) : (
            <>
              <div className="absolute top-5 right-5 z-10">
                <IconButton name="x" label={m.settings_close()} onClick={closeSettings} className="size-9 bg-surface" />
              </div>
              <Side section={section} />
            </>
          )}
          <div
            id="settings-main"
            key={`${section}/${app ?? ""}`}
            className="min-h-0 min-w-0 overflow-y-auto overscroll-contain px-10 pb-10 max-[900px]:px-6 max-[600px]:px-4 max-[600px]:pb-[calc(1.5rem+var(--safe-bottom))]"
          >
            {home ? (
              <PhoneHome>
                <SectionRows />
              </PhoneHome>
            ) : (
              <>
                {app && !phone && (
                  <TextButton quiet onClick={() => selectSettingsSection(section)} className="mt-8 -mb-6 ml-5 inline-flex items-center gap-1">
                    <Icon name="left" />
                    {LABELS[section]()}
                  </TextButton>
                )}
                {app ? <AppPage name={app} /> : BODIES[section]()}
              </>
            )}
          </div>
        </DialogContent>
      )}
    </Dialog>
  );
}

/** 哪几类有一项要处理：模型里有提供商缺密钥，连接里有应用要登录或连不上，保险库里有打不开的，通用里配置有提醒。 */
function useSectionWarnings(): Record<SettingsSection, boolean> {
  const check = useConfigCheck();
  const models = useConfigModels();
  const mcp = useMcp();
  const vault = useVault();
  return {
    general: actionableIssues(check.data?.issues ?? []).length > 0,
    models: !!models.data?.providers.some((p) => !p.key_set && !p.auth),
    vault: !!vault.data?.secrets.some((s) => s.sealed),
    connect: !!mcp.data?.servers.some((s) => s.enabled && (s.state === "needs_auth" || s.state === "failed")),
    permissions: false,
  };
}

const sheetButton = "size-11 bg-card text-text shadow-ring narrow:after:inset-0";

const WarningDot = () => <span role="img" aria-label={m.settings_needs_attention()} title={m.settings_needs_attention()} className="ml-auto size-2 shrink-0 rounded-full bg-wait-dot" />;

/** 手机设置首页里几个大类的入口，一行一个。 */
function SectionRows() {
  const warnings = useSectionWarnings();
  return SETTINGS_SECTIONS.filter((key) => key !== "general").map((key) => (
    <button key={key} type="button" onClick={() => selectSettingsSection(key)} className="flex min-h-14 w-full cursor-pointer items-center gap-3 border-b border-rule text-left text-read last:border-b-0">
      <Icon name={ICONS[key]} className="size-4.5 shrink-0" />
      <span className="min-w-0 flex-1 truncate">{LABELS[key]()}</span>
      {warnings[key] && <WarningDot />}
      <Icon name="right" className="size-4 shrink-0 text-faint" />
    </button>
  ));
}

function Side({ section }: { section: SettingsSection }) {
  const warnings = useSectionWarnings();
  return (
    <nav
      aria-label={m.settings_nav()}
      className="flex min-h-0 flex-col gap-1 border-r border-rule p-3"
    >
      {SETTINGS_SECTIONS.map((key) => (
        <button
          key={key}
          type="button"
          aria-current={key === section ? "page" : undefined}
          onClick={() => selectSettingsSection(key)}
          className={cn(
            "flex h-11 shrink-0 cursor-pointer items-center gap-3 rounded-control px-3 text-left text-read transition-colors hover:bg-hover",
            key === section && "bg-active hover:bg-active",
          )}
        >
          <Icon name={ICONS[key]} className="size-4.5 shrink-0" />
          <span className="truncate">{LABELS[key]()}</span>
          {warnings[key] && <WarningDot />}
        </button>
      ))}
    </nav>
  );
}

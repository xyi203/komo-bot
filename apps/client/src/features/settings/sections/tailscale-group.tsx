import { keys, setTailscale, useAuthMe, useTailscale } from "@komo/api";
import type { TailscaleStatus } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { CopyButton } from "@/components/copy-button";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, SettingsCard, Switch } from "../controls";

const DOWNLOAD = "https://tailscale.com/download";

/**
 * 通用里的「用手机访问」：一个开关，打开后 Gateway 自己配好 Tailscale，登录了同一个账号的设备直接能打开。
 * 状态以 Gateway 问到的为准，每次打开设置、切回这个窗口都重取（人常常是去装 Tailscale 或开 HTTPS 再回来的）。
 */
export function TailscaleGroup() {
  const queryClient = useQueryClient();
  const remote = useAuthMe().data?.credential === "tailscale";
  const status = useTailscale().data;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // 旧 Gateway 没有这个接口、或连不上：整组不画
  if (!status) return null;

  const set = async (enabled: boolean) => {
    setBusy(true);
    setError("");
    try {
      queryClient.setQueryData<TailscaleStatus>(keys.tailscale, await setTailscale(enabled));
    } catch (failure) {
      setError(errorText(failure));
      void queryClient.invalidateQueries({ queryKey: keys.tailscale });
    }
    setBusy(false);
  };

  const problem = problemText(status);
  return (
    <Group title={m.tailscale_group()} hint={status.app === "ready" && !status.enabled ? m.tailscale_name_public() : undefined}>
      <SettingsCard>
        <CardRow
          inline
          title={m.tailscale_title()}
          desc={busy && !status.enabled ? m.tailscale_working() : describe(status, remote)}
          control={
            status.app === "missing" && !status.enabled ? (
              <LinkButton href={DOWNLOAD}>{m.tailscale_download()}</LinkButton>
            ) : // 正经它连着的设备关掉就断了自己，也打不开第二次，所以只给看
            remote ? null : (
              <Switch checked={status.enabled} label={m.tailscale_title()} disabled={busy || (!status.enabled && status.app !== "ready")} onChange={(next) => void set(next)} />
            )
          }
        />
        {error && <FormError>{error}</FormError>}
      </SettingsCard>
      {status.consent_url && (
        <SettingsCard>
          <CardRow
            title={m.tailscale_consent_title()}
            desc={m.tailscale_consent_desc()}
            control={
              <>
                <LinkButton href={status.consent_url}>{m.tailscale_consent_open()}</LinkButton>
                <Button size="sm" disabled={busy} onClick={() => void set(true)}>
                  {m.tailscale_consent_done()}
                </Button>
              </>
            }
          />
        </SettingsCard>
      )}
      {status.enabled && status.url && (
        <SettingsCard>
          <CardRow inline title={m.tailscale_address()} desc={<span className="font-mono [overflow-wrap:anywhere] select-all">{status.url}</span>} control={<CopyButton text={status.url} />} />
        </SettingsCard>
      )}
      {problem && (
        <SettingsCard>
          <CardRow
            title={m.tailscale_problem()}
            desc={problem}
            control={
              !remote && (
                <Button size="sm" disabled={busy} onClick={() => void set(true)}>
                  {m.tailscale_reconnect()}
                </Button>
              )
            }
          />
        </SettingsCard>
      )}
    </Group>
  );
}

function describe(status: TailscaleStatus, remote: boolean): string {
  switch (status.app) {
    case "missing":
      return m.tailscale_missing();
    case "stopped":
      return m.tailscale_stopped();
    case "signed_out":
      return m.tailscale_signed_out();
    default: {
      const login = status.login ?? m.tailscale_your_account();
      if (remote) return m.tailscale_on_remote({ login });
      return status.enabled ? m.tailscale_on({ login }) : m.tailscale_off({ login });
    }
  }
}

function problemText(status: TailscaleStatus): string {
  switch (status.problem) {
    case "account_changed":
      return m.tailscale_problem_account();
    case "not_serving":
      return m.tailscale_problem_serving();
    case "public":
      return m.tailscale_problem_public();
    default:
      return "";
  }
}

/** 样子和小按钮一样的外链。 */
function LinkButton({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      className="inline-flex h-7 shrink-0 items-center justify-center rounded-full bg-card px-3 text-label font-medium whitespace-nowrap text-text no-underline shadow-ring-control hover:bg-hover-on-white"
    >
      {children}
    </a>
  );
}

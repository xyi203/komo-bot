import { keys, setTailscale, signOutTailscale, useAuthMe, useTailscale } from "@komo/api";
import type { TailscaleStatus } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { CopyButton } from "@/components/copy-button";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { CardRow, FormError, Group, SettingsCard, Switch } from "../controls";

/**
 * 通用里的「用手机访问」：一个开关，打开后 Komo 自己加入用户的 Tailscale 网络，登录了同一个账号的设备直接能打开。
 * 登录、开启 HTTPS 都在 Tailscale 的网页上做，做完这里自己往下走。
 */
export function TailscaleGroup() {
  const queryClient = useQueryClient();
  const remote = useAuthMe().data?.credential === "tailscale";
  const status = useTailscale().data;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // 旧 Gateway 没有这个接口、或连不上：整组不画
  if (!status) return null;

  const run = async (change: () => Promise<TailscaleStatus>) => {
    setBusy(true);
    setError("");
    try {
      // 先停下正在路上的那次查询，免得旧状态盖回来
      await queryClient.cancelQueries({ queryKey: keys.tailscale });
      queryClient.setQueryData<TailscaleStatus>(keys.tailscale, await change());
    } catch (failure) {
      setError(errorText(failure));
      void queryClient.invalidateQueries({ queryKey: keys.tailscale });
    }
    setBusy(false);
  };

  const step = nextStep(status);
  return (
    <Group title={m.tailscale_group()}>
      <SettingsCard>
        <CardRow
          inline
          title={m.tailscale_title()}
          desc={describe(status, remote)}
          control={
            // 正经它连着的设备关掉就断了自己，也打不开第二次，所以只给看
            remote || (status.phase === "missing" && !status.enabled) ? null : (
              <Switch checked={status.enabled} label={m.tailscale_title()} disabled={busy} onChange={(next) => void run(() => setTailscale(next))} />
            )
          }
        />
        {(error || status.message) && <FormError>{error || status.message}</FormError>}
      </SettingsCard>
      {step && (
        <SettingsCard>
          <CardRow title={step.title} desc={step.desc} control={<LinkButton href={step.url}>{step.open}</LinkButton>} />
        </SettingsCard>
      )}
      {status.url && (
        <SettingsCard>
          <CardRow inline title={m.tailscale_address()} desc={<span className="font-mono [overflow-wrap:anywhere] select-all">{status.url}</span>} control={<CopyButton text={status.url} />} />
        </SettingsCard>
      )}
      {status.login && !remote && (
        <SettingsCard>
          <CardRow
            inline
            title={m.tailscale_account()}
            desc={<span className="[overflow-wrap:anywhere]">{status.login}</span>}
            control={
              <Button size="sm" disabled={busy} onClick={() => void run(signOutTailscale)}>
                {m.tailscale_sign_out()}
              </Button>
            }
          />
        </SettingsCard>
      )}
    </Group>
  );
}

function describe(status: TailscaleStatus, remote: boolean): string {
  const login = status.login ?? m.tailscale_your_account();
  switch (status.phase) {
    case "missing":
      return m.tailscale_missing();
    case "starting":
      return m.tailscale_starting();
    case "sign_in":
      return m.tailscale_waiting_sign_in();
    case "approval":
      return m.tailscale_approval();
    case "https":
      return m.tailscale_waiting_https();
    case "certificate":
      return m.tailscale_certificate();
    case "ready":
      return remote ? m.tailscale_on_remote({ login }) : m.tailscale_on({ login });
    case "failed":
      return m.tailscale_failed();
    default:
      return m.tailscale_off();
  }
}

/** 要用户去 Tailscale 网页上做的那一步。 */
function nextStep({ phase, action_url: url }: TailscaleStatus) {
  if (!url) return null;
  if (phase === "sign_in") return { url, title: m.tailscale_sign_in_title(), desc: m.tailscale_sign_in_desc(), open: m.tailscale_sign_in_open() };
  if (phase === "https") return { url, title: m.tailscale_https_title(), desc: m.tailscale_https_desc(), open: m.tailscale_https_open() };
  return null;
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

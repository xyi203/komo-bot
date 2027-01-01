import { configKeys } from "@komo/api";
import type { BotDetail, McpServerView } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { appName } from "@/features/settings/app-tools";
import { issueText } from "@/features/settings/mcp-issue";
import { AppState } from "@/features/settings/sections/app-page";
import { openSettings } from "@/features/settings/store";
import { useMcpLogin } from "@/features/settings/use-mcp-login";
import { errorReason, errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { DeskAction, DeskGroup, DeskIcon, deskLink, DeskRow } from "./desktop-parts";
import { useSaveBot } from "./use-save-bot";

/**
 * 只给这个 bot 连的应用（docs/mcp.md §2.11）：从全局配着的应用里挑，换个账号登录，登录单独存。
 * 连了就用自己这份，不再用全局那份；每个工具要不要问跟全局一样。
 */
export function OwnApps({ detail }: { detail: BotDetail }) {
  const login = useMcpLogin();
  const queryClient = useQueryClient();
  const { busy, save } = useSaveBot(detail.id);
  const [failure, setFailure] = useState("");
  const servers = login.mcp.data?.servers ?? [];
  const own = servers.filter((server) => server.bot === detail.id);
  const addable = servers.filter((server) => !server.bot && server.oauth && !detail.own_apps.includes(server.name));
  const signIn = async (server: McpServerView) => {
    setFailure("");
    try {
      await login.start(server.name, server.state);
    } catch (error) {
      setFailure(m.mcp_login_failed({ message: errorReason(error) }));
    }
  };
  const change = async (apps: string[]) => {
    setFailure("");
    await save({ own_apps: apps });
    await queryClient.invalidateQueries({ queryKey: configKeys.mcp });
  };
  return (
    <DeskGroup
      title={m.bot_apps()}
      action={
        addable.length > 0 && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <DeskAction disabled={busy}>{m.nav_connect_apps()}</DeskAction>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-48">
              {addable.map((server) => (
                <DropdownMenuItem key={server.name} onSelect={() => void change([...detail.own_apps, server.name])}>
                  {appName(server.name)}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        )
      }
    >
      {login.mcp.isError && <DeskRow title={<span className="text-muted">{m.mcp_load_error({ message: errorText(login.mcp.error) })}</span>} />}
      {own.map((server) => (
        <OwnApp
          key={server.name}
          server={server}
          busy={busy}
          waiting={login.waiting === server.name}
          link={login.link?.name === server.name ? login.link.url : undefined}
          onSignIn={() => void signIn(server)}
          onRemove={() => void change(detail.own_apps.filter((app) => app !== server.app))}
        />
      ))}
      {failure && (
        <p role="alert" className="m-0 border-b border-rule py-2.5 text-label text-negative">
          {failure}
        </p>
      )}
      <button type="button" onClick={() => openSettings("connect")} className={deskLink}>
        <DeskIcon name="plug" />
        <span className="min-w-0 flex-1">{m.bot_apps_shared()}</span>
        <Icon name="right" className="size-4 text-faint" />
      </button>
    </DeskGroup>
  );
}

function OwnApp({ server, busy, waiting, link, onSignIn, onRemove }: { server: McpServerView; busy: boolean; waiting: boolean; link?: string; onSignIn: () => void; onRemove: () => void }) {
  const [sure, setSure] = useState(false);
  const name = appName(server.app ?? server.name);
  return (
    <DeskRow
      icon={
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-control bg-card text-label font-semibold shadow-ring">
          {name.charAt(0)}
        </span>
      }
      title={name}
      desc={
        <>
          <AppState app={server} />
          {waiting && <span className="block">{m.mcp_login_waiting()}</span>}
          {link && (
            <a href={link} target="_blank" rel="noopener noreferrer" className="block text-text underline underline-offset-3">
              {m.mcp_login_blocked()}
            </a>
          )}
          {server.state === "failed" && server.issue && <span className="block text-negative">{issueText(server.issue)}</span>}
        </>
      }
    >
      {(server.state === "needs_auth" || server.state === "failed") && (
        <Button size="sm" variant="primary" disabled={busy || waiting} onClick={onSignIn}>
          {m.mcp_login()}
        </Button>
      )}
      <DropdownMenu onOpenChange={() => setSure(false)}>
        <DropdownMenuTrigger asChild>
          <IconButton name="more" size="sm" label={m.bot_app_actions({ name })} disabled={busy} className="shrink-0 text-muted" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-44">
          <DropdownMenuItem
            danger
            onSelect={(event) => {
              if (sure) return onRemove();
              event.preventDefault();
              setSure(true);
            }}
          >
            {sure ? m.app_disconnect_confirm() : m.app_disconnect()}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </DeskRow>
  );
}

import { configKeys, disconnectMcp, keys, reconnectMcp, setMcpServerEnabled, setToolPermission } from "@komo/api";
import type { McpServersResponse, McpServerView, McpToolView, ToolPermission } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { Spinner } from "@/components/spinner";
import { Button } from "@/components/ui/button";
import { errorReason, errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { appName, groupPermission, matchesTool, toolName } from "../app-tools";
import { FormError, Group, Hint, KState, NativeSelect, SettingsCard, TextInput } from "../controls";
import { issueLink, issueReason, issueText } from "../mcp-issue";
import { useMcpLogin } from "../use-mcp-login";

// 工具多过这么多才给搜索框
const SEARCH_FROM = 8;

/** 应用的图标：没有图可用，先放名字的第一个字。 */
export function AppIcon({ name, large }: { name: string; large?: boolean }) {
  return (
    <span aria-hidden="true" className={cn("grid shrink-0 place-items-center bg-raised font-semibold text-text shadow-ring", large ? "size-14 rounded-2xl text-[22px]" : "size-9 rounded-control text-read")}>
      {name.charAt(0).toUpperCase()}
    </span>
  );
}

export function AppState({ app }: { app: McpServerView }) {
  switch (app.state) {
    case "connected":
      return <KState tone="ok">{m.mcp_state_connected()}</KState>;
    case "connecting":
      return (
        <span className="inline-flex items-center gap-1.5 text-small text-muted">
          <Spinner small />
          {m.mcp_state_connecting()}
        </span>
      );
    case "needs_auth":
      return <KState tone="warn">{m.mcp_state_needs_auth()}</KState>;
    case "disabled":
      return <KState>{m.mcp_state_disabled()}</KState>;
    default:
      return <KState tone="bad">{m.mcp_state_failed()}</KState>;
  }
}

/** 一个应用的详情（设置 → 连接里点进来，docs/web.md §15）：图标、名字、说明、连接和断开，下面是它的工具要不要先问。bot 资料页里也用，`children` 是那边多出来的一组。 */
export function AppPage({ name, children }: { name: string; children?: ReactNode }) {
  const login = useMcpLogin();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");
  const [confirming, setConfirming] = useState(false);
  const mcp = login.mcp;
  const app = mcp.data?.servers.find((server) => server.name === name);

  const put = (data: McpServersResponse) => queryClient.setQueryData(configKeys.mcp, data);
  const act = async (run: () => Promise<unknown>, failed: (message: string) => string) => {
    setBusy(true);
    setFailure("");
    try {
      await run();
    } catch (error) {
      setFailure(failed(errorReason(error)));
    }
    setBusy(false);
  };
  const signIn = () => act(() => login.start(name, app?.state ?? "needs_auth"), (message) => m.mcp_login_failed({ message }));
  const connect = async () => {
    await act(async () => put(await setMcpServerEnabled(name, true)), (message) => m.connect_toggle_failed({ message }));
    if (app?.oauth) await act(() => login.start(name, "needs_auth"), (message) => m.mcp_login_failed({ message }));
  };
  const reconnect = () =>
    act(
      async () => {
        await reconnectMcp([name]);
        await queryClient.invalidateQueries({ queryKey: configKeys.mcp });
      },
      (message) => m.mcp_reconnect_failed({ message }),
    );
  const disconnect = async () => {
    await act(async () => put(await disconnectMcp(name)), (message) => m.connect_toggle_failed({ message }));
    setConfirming(false);
  };
  const permit = (tools: readonly McpToolView[], permission: ToolPermission) =>
    act(
      async () => {
        put(await setToolPermission(name, { tools: tools.map((tool) => tool.name), permission }));
        // 「直接做」就是权限页里的一条「不用问」
        await queryClient.invalidateQueries({ queryKey: keys.permissions });
      },
      (message) => m.connect_toggle_failed({ message }),
    );

  if (mcp.isError) return <BlockError message={m.mcp_load_error({ message: errorText(mcp.error) })} onRetry={() => void mcp.refetch()} />;
  if (!mcp.data) return <SkeletonRows count={4} />;
  if (!app) return <p className="px-5 pt-10 text-label text-muted">{m.app_gone()}</p>;
  // `hidden` 的在配置里就没给 Bot，列出来改了也没用
  const tools = app.tools.filter((tool) => tool.exposure !== "hidden");
  return (
    <>
      <div className="mb-7 px-5 pt-10 max-[600px]:px-4 max-[600px]:pt-3">
        <AppIcon name={app.name} large />
        <h3 className="mt-4 mb-0 text-page-title font-semibold max-[600px]:text-section">{appName(app.name)}</h3>
        {app.description && <p className="mt-1.5 mb-0 text-label leading-5 text-muted">{app.description}</p>}
      </div>
      {children}
      <Group>
        <SettingsCard>
          <div className="flex flex-wrap items-center gap-2">
            <span className="mr-auto">
              <AppState app={app} />
            </span>
            {!app.enabled ? (
              <Button size="sm" variant="primary" disabled={busy} onClick={() => void connect()}>
                {m.card_connect()}
              </Button>
            ) : confirming ? (
              <>
                <Button size="sm" variant="danger" disabled={busy} onClick={() => void disconnect()}>
                  {m.app_disconnect_confirm()}
                </Button>
                <Button size="sm" disabled={busy} onClick={() => setConfirming(false)}>
                  {m.cancel()}
                </Button>
              </>
            ) : (
              <>
                {app.oauth && (app.state === "needs_auth" || app.state === "failed") && (
                  <Button size="sm" variant={app.state === "needs_auth" ? "primary" : "default"} disabled={busy || !!login.waiting} onClick={() => void signIn()}>
                    {m.mcp_login()}
                  </Button>
                )}
                {app.state !== "needs_auth" && (
                  <Button size="sm" disabled={busy} onClick={() => void reconnect()}>
                    {m.mcp_reconnect()}
                  </Button>
                )}
                <Button size="sm" disabled={busy} onClick={() => setConfirming(true)}>
                  {m.app_disconnect()}
                </Button>
              </>
            )}
          </div>
          {confirming && <Hint>{app.oauth ? m.app_disconnect_hint_login() : m.app_disconnect_hint()}</Hint>}
          <Trouble app={app} />
          {login.waiting && <Hint>{m.mcp_login_waiting()}</Hint>}
          {login.link && (
            <Hint>
              <a href={login.link.url} target="_blank" rel="noopener noreferrer" className="text-text underline underline-offset-3">
                {m.mcp_login_blocked()}
              </a>
            </Hint>
          )}
          {failure && <FormError>{failure}</FormError>}
        </SettingsCard>
      </Group>
      {tools.length > 0 ? <Tools tools={tools} busy={busy} onPermit={permit} /> : app.state === "connected" ? <Hint className="px-5">{m.mcp_no_tools()}</Hint> : null}
    </>
  );
}

/** 连不上时为什么、该做什么；服务方的原话另起一行。 */
function Trouble({ app }: { app: McpServerView }) {
  if (app.state !== "failed") return null;
  if (!app.issue) return app.detail ? <Hint bad>{app.detail}</Hint> : null;
  const link = issueLink(app.issue);
  const reason = issueReason(app.issue);
  return (
    <>
      <Hint bad>{issueText(app.issue)}</Hint>
      {reason && <p className="mt-1 mb-0 text-small leading-5 text-muted [overflow-wrap:anywhere]">{reason}</p>}
      {app.endpoint && <p className="mt-1 mb-0 font-mono text-small leading-5 text-faint [overflow-wrap:anywhere]">{app.endpoint}</p>}
      {link && (
        <a href={link.href} target="_blank" rel="noopener noreferrer" className="mt-1 inline-block text-label text-text underline underline-offset-3">
          {m.mcp_issue_link({ host: link.host })}
        </a>
      )}
    </>
  );
}

const LEVELS: Record<ToolPermission, () => string> = { allow: m.tool_allow, risky: m.tool_risky, ask: m.tool_ask, off: m.tool_off };
// 查看的本来就不问，「有风险先问」对它没有意义
const READ_LEVELS: ToolPermission[] = ["allow", "ask", "off"];
const WRITE_LEVELS: ToolPermission[] = ["allow", "risky", "ask", "off"];

function LevelSelect({ value, levels, label, disabled, onChange }: { value: ToolPermission | null; levels: ToolPermission[]; label: string; disabled: boolean; onChange: (next: ToolPermission) => void }) {
  return (
    <NativeSelect aria-label={label} value={value ?? ""} disabled={disabled} onChange={(event) => onChange(event.target.value as ToolPermission)} className="w-36 min-w-0 shrink-0 max-[600px]:w-32">
      {value === null && (
        <option value="" disabled>
          {m.tool_mixed()}
        </option>
      )}
      {levels.map((level) => (
        <option key={level} value={level}>
          {LEVELS[level]()}
        </option>
      ))}
    </NativeSelect>
  );
}

type Permit = (tools: readonly McpToolView[], permission: ToolPermission) => void;

function Tools({ tools, busy, onPermit }: { tools: McpToolView[]; busy: boolean; onPermit: Permit }) {
  const [query, setQuery] = useState("");
  const searching = query.trim() !== "";
  const found = searching ? tools.filter((tool) => matchesTool(tool, query)) : tools;
  const reads = found.filter((tool) => tool.reads);
  const writes = found.filter((tool) => !tool.reads);
  return (
    <>
      {tools.length > SEARCH_FROM && <TextInput type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={m.app_tools_search()} aria-label={m.app_tools_search()} className="mt-8 w-full" />}
      <Group title={m.app_tools()} hint={m.app_tools_hint()}>
        {reads.length > 0 && <ToolGroup title={m.app_tools_read()} tools={reads} levels={READ_LEVELS} searching={searching} busy={busy} onPermit={onPermit} />}
        {writes.length > 0 && <ToolGroup title={m.app_tools_write()} tools={writes} levels={WRITE_LEVELS} searching={searching} busy={busy} onPermit={onPermit} />}
        {found.length === 0 && <p className="m-0 py-4 text-label text-muted">{m.app_tools_none()}</p>}
      </Group>
    </>
  );
}

/** 一组工具：右边一次改整组，点左边展开逐个改。搜索时一直展开，只列搜到的，不给整组改。 */
function ToolGroup({ title, tools, levels, searching, busy, onPermit }: { title: string; tools: McpToolView[]; levels: ToolPermission[]; searching: boolean; busy: boolean; onPermit: Permit }) {
  const [opened, setOpened] = useState(false);
  const open = opened || searching;
  return (
    <div className="border-b border-rule last:border-b-0">
      <div className="flex min-h-15 items-center gap-3">
        <button type="button" aria-expanded={open} disabled={searching} onClick={() => setOpened(!opened)} className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 self-stretch text-left disabled:cursor-default">
          <Icon name="right" className={cn("size-4 shrink-0 text-faint transition-transform", open && "rotate-90")} />
          <span className="text-read">{title}</span>
          <span className="text-small text-muted tabular-nums">{m.mcp_tool_count({ count: tools.length })}</span>
        </button>
        {!searching && <LevelSelect value={groupPermission(tools)} levels={levels} label={title} disabled={busy} onChange={(next) => onPermit(tools, next)} />}
      </div>
      {open && (
        <ul className="m-0 list-none p-0 pb-2 pl-6 max-[600px]:pl-0">
          {tools.map((tool) => (
            <li key={tool.name} className="flex items-center gap-3 border-t border-rule py-2.5">
              <span className="min-w-0 flex-1">
                <span className="block text-label leading-5 [overflow-wrap:anywhere]" title={tool.name}>
                  {toolName(tool)}
                </span>
                {tool.description && <span className="line-clamp-2 text-small leading-4.5 text-muted">{tool.description}</span>}
              </span>
              <LevelSelect value={tool.permission} levels={levels} label={toolName(tool)} disabled={busy} onChange={(next) => onPermit([tool], next)} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

import { useMcp, useSkills } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { appName } from "@/features/settings/app-tools";
import { CardRow, Group, SettingsCard, Switch, TextInput } from "@/features/settings/controls";
import { AppPage } from "@/features/settings/sections/app-page";
import { openSettings } from "@/features/settings/store";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { PanelPage, PlaceRow, WithDetail, type PanelPlace } from "./bot-panel-page";
import { useSaveBot } from "./use-save-bot";

const SEARCH_FROM = 8;

const toggled = (off: readonly string[], name: string, on: boolean) => (on ? off.filter((other) => other !== name) : [...off, name]);

/** 它能用的技能，一行一个开关。默认都能用，全局关着的不列。 */
export function SkillsPlace({ id, onBack }: { id: string; onBack: () => void }) {
  return (
    <PanelPage title={m.connect_tab_skills()} onBack={onBack}>
      <WithDetail id={id}>{(detail) => <Skills detail={detail} />}</WithDetail>
    </PanelPage>
  );
}

function Skills({ detail }: { detail: BotDetail }) {
  const { busy, save } = useSaveBot(detail.id);
  const [query, setQuery] = useState("");
  const skills = useSkills();
  const all = skills.data?.skills.filter((skill) => skill.enabled) ?? [];
  const wanted = query.trim().toLowerCase();
  const found = all.filter((skill) => `${skill.name} ${skill.description ?? ""}`.toLowerCase().includes(wanted));
  const note = skills.isError ? m.connect_skills_load_error({ message: errorText(skills.error) }) : !skills.data ? m.sessions_loading() : all.length ? m.app_tools_none() : m.connect_skills_none();
  return (
    <>
      {all.length > SEARCH_FROM && (
        <TextInput type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder={m.bot_skills_search()} aria-label={m.bot_skills_search()} className="w-full" />
      )}
      <Group>
        {found.map((skill) => (
          <SettingsCard key={skill.name}>
            <CardRow
              inline
              title={<span className="[overflow-wrap:anywhere]">{skill.name}</span>}
              desc={skill.description && <span className="line-clamp-2">{skill.description}</span>}
              control={<Switch checked={!detail.skills_off.includes(skill.name)} disabled={busy} label={skill.name} onChange={(on) => void save({ skills_off: toggled(detail.skills_off, skill.name, on) })} />}
            />
          </SettingsCard>
        ))}
        {!found.length && <p className="m-0 py-4 text-label text-muted">{note}</p>}
      </Group>
    </>
  );
}

/** 它能用的应用，点进去开关和看工具。整台关着的不列。 */
export function AppsPlace({ id, onOpen, onBack }: { id: string; onOpen: (place: PanelPlace) => void; onBack: () => void }) {
  const mcp = useMcp();
  const servers = mcp.data?.servers.filter((server) => server.enabled) ?? [];
  const state = (server: (typeof servers)[number]) =>
    server.state === "needs_auth" ? m.mcp_state_needs_auth() : server.state === "failed" ? m.mcp_state_failed() : undefined;
  return (
    <PanelPage title={m.connect_tab_apps()} onBack={onBack}>
      <WithDetail id={id}>
        {(detail) => (
          <Group>
            {servers.map((server) => (
              <PlaceRow
                key={server.name}
                title={appName(server.name)}
                desc={state(server)}
                value={detail.apps_off.includes(server.name) ? m.bot_app_off() : m.bot_app_on()}
                onClick={() => onOpen({ at: "app", name: server.name })}
              />
            ))}
            {!servers.length && (
              <p className="m-0 border-b border-rule py-4 text-label text-muted">{mcp.isError ? m.mcp_load_error({ message: errorText(mcp.error) }) : mcp.data ? m.bot_apps_empty() : m.sessions_loading()}</p>
            )}
            <button type="button" onClick={() => openSettings("connect")} className="flex min-h-14 w-full cursor-pointer items-center gap-3 text-left text-read">
              <Icon name="plus" className="size-4.5 text-muted" />
              {m.nav_connect_apps()}
            </button>
          </Group>
        )}
      </WithDetail>
    </PanelPage>
  );
}

/** 一个应用：给不给这个 bot 用是它自己的，连接和工具权限是大家共用的（和设置 › 连接里是同一份）。 */
export function AppPlace({ id, name, onBack }: { id: string; name: string; onBack: () => void }) {
  return (
    <PanelPage title={m.connect_tab_apps()} onBack={onBack}>
      <AppPage name={name}>
        <WithDetail id={id}>{(detail) => <AppSwitch detail={detail} name={name} />}</WithDetail>
      </AppPage>
    </PanelPage>
  );
}

function AppSwitch({ detail, name }: { detail: BotDetail; name: string }) {
  const { busy, save } = useSaveBot(detail.id);
  return (
    <Group hint={m.bot_app_shared_hint()}>
      <SettingsCard>
        <CardRow
          inline
          title={m.bot_app_use({ name: detail.name })}
          control={<Switch checked={!detail.apps_off.includes(name)} disabled={busy} label={m.bot_app_use({ name: detail.name })} onChange={(on) => void save({ apps_off: toggled(detail.apps_off, name, on) })} />}
        />
      </SettingsCard>
    </Group>
  );
}

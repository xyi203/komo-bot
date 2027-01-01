import { useSkills } from "@komo/api";
import type { BotDetail } from "@komo/protocol";
import { useState } from "react";
import { CardRow, Group, SettingsCard, Switch, TextInput } from "@/features/settings/controls";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { PanelPage, WithDetail } from "./bot-panel-page";
import { useSaveBot } from "./use-save-bot";

const SEARCH_FROM = 8;

export const toggled = (off: readonly string[], name: string, on: boolean) => (on ? off.filter((other) => other !== name) : [...off, name]);

export function SkillRow({ skill, on, busy, onChange }: { skill: { name: string; description?: string | null }; on: boolean; busy: boolean; onChange: (on: boolean) => void }) {
  return (
    <SettingsCard>
      <CardRow
        inline
        title={<span className="[overflow-wrap:anywhere]">{skill.name}</span>}
        desc={skill.description && <span className="line-clamp-2">{skill.description}</span>}
        control={<Switch checked={on} disabled={busy} label={skill.name} onChange={onChange} />}
      />
    </SettingsCard>
  );
}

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
          <SkillRow key={skill.name} skill={skill} on={!detail.skills_off.includes(skill.name)} busy={busy} onChange={(on) => void save({ skills_off: toggled(detail.skills_off, skill.name, on) })} />
        ))}
        {!found.length && <p className="m-0 py-4 text-label text-muted">{note}</p>}
      </Group>
    </>
  );
}

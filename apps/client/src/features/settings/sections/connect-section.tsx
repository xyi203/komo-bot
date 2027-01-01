import { configKeys, isApiError, setSkillEnabled, useMcp, useSkills } from "@komo/api";
import type { SkillsResponse } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { BlockError, SkeletonRows } from "@/components/page";
import { errorText } from "@/lib/errors";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";
import { appName } from "../app-tools";
import { FormError, Group, Panel, Segmented, Switch } from "../controls";
import { SectionHead } from "../section-head";
import { selectSettingsSection } from "../store";
import { AppIcon, AppState } from "./app-page";

type Tab = "apps" | "skills";

// 一行：名字（下面一句说明）| 开关
const ROW = "grid min-h-14 grid-cols-[minmax(0,1fr)_44px] items-center gap-x-4 px-3";

/** 连接（docs/web.md §15）：应用一行一个，点进去是它的详情页；技能一行一个开关。加应用和技能目录在配置文件里。 */
export function ConnectSection() {
  const [tab, setTab] = useState<Tab>("apps");
  const tabs = (
    <Segmented
      label={m.settings_sec_connect()}
      value={tab}
      onChange={setTab}
      options={[
        { value: "apps", label: m.connect_tab_apps() },
        { value: "skills", label: m.connect_tab_skills() },
      ]}
    />
  );
  return (
    <>
      <SectionHead title={m.settings_sec_connect()} description={tab === "apps" ? m.connect_apps_desc() : m.connect_skills_desc()} right={tabs} />
      <Group>{tab === "apps" ? <Apps /> : <SkillsTable />}</Group>
    </>
  );
}

function Apps() {
  const mcp = useMcp();
  if (mcp.isError) return <BlockError message={m.mcp_load_error({ message: errorText(mcp.error) })} onRetry={() => void mcp.refetch()} />;
  if (!mcp.data) return <SkeletonRows count={3} />;
  // bot 自己连的在它的设置页里
  const shared = mcp.data.servers.filter((server) => !server.bot);
  if (shared.length === 0) {
    return (
      <Panel className="py-4">
        <p className="m-0 text-label text-muted">{m.mcp_none()}</p>
      </Panel>
    );
  }
  // 断开的排在后面
  const apps = shared.sort((a, b) => Number(b.enabled) - Number(a.enabled));
  return apps.map((app) => (
    <button key={app.name} type="button" onClick={() => selectSettingsSection("connect", app.name)} className="flex min-h-16 w-full cursor-pointer items-center gap-3.5 border-b border-rule py-3 text-left last:border-b-0">
      <AppIcon name={app.name} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-read leading-5.5">{appName(app.name)}</span>
        <AppState app={app} />
      </span>
      <Icon name="right" className="size-4 shrink-0 text-faint" />
    </button>
  ));
}

function SkillsTable() {
  const skills = useSkills();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState("");
  const [failure, setFailure] = useState<{ name: string; text: string } | null>(null);

  const toggle = async (name: string, next: boolean) => {
    setBusy(name);
    setFailure(null);
    try {
      queryClient.setQueryData<SkillsResponse>(configKeys.skills, await setSkillEnabled(name, next));
    } catch (error) {
      setFailure({ name, text: m.connect_toggle_failed({ message: errorText(error) }) });
    }
    setBusy("");
  };

  if (skills.isError && isApiError(skills.error) && skills.error.status === 404) {
    return (
      <Panel>
        <p className="text-label text-muted">{m.connect_skills_old_gateway()}</p>
      </Panel>
    );
  }
  if (skills.isError) return <BlockError message={m.connect_skills_load_error({ message: errorText(skills.error) })} onRetry={() => void skills.refetch()} />;
  if (!skills.data) return <SkeletonRows count={3} />;
  const list = skills.data.skills;
  if (list.length === 0) {
    return (
      <Panel>
        <p className="text-label text-muted">{m.connect_skills_none()}</p>
      </Panel>
    );
  }
  return (
    <div className="-mx-3 max-[600px]:-mx-2">
      {list.map((skill) => (
        <div key={skill.name} className={cn("border-t border-rule first:border-t-0", !skill.enabled && "opacity-70")}>
          <div className={cn(ROW, "py-2.5")}>
            <span className="flex min-w-0 items-start gap-2.5">
              <Icon name="file" className="mt-1 text-muted" />
              <span className="min-w-0">
                <span className="block truncate font-mono" title={skill.path}>
                  {skill.name}
                </span>
                {skill.description && <span className="line-clamp-2 text-small leading-4.5 text-muted">{skill.description}</span>}
                {skill.enabled && skill.unavailable && <span className="mt-0.5 block text-small leading-4.5 text-pill-wait-ink">{m.connect_skill_unavailable({ reason: skill.unavailable })}</span>}
              </span>
            </span>
            <span className="justify-self-end">
              <Switch checked={skill.enabled} label={skill.name} disabled={busy !== ""} onChange={(next) => void toggle(skill.name, next)} />
            </span>
          </div>
          {failure?.name === skill.name && <FormError className="mt-0 mb-2 px-3">{failure.text}</FormError>}
        </div>
      ))}
    </div>
  );
}
